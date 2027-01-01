/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Dex♪ <dexes.ttp@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Atomic.h>
#include <AK/ByteString.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/Time.h>
#include <AK/Utf16String.h>
#include <LibCore/EventReceiver.h>
#include <LibCore/ImmutableBytes.h>
#include <LibCore/Timer.h>
#include <LibFetch/Fetch/Engine/NetworkLoadRequest.h>
#include <LibFetch/Fetch/Engine/NetworkLoader.h>
#include <LibGC/Function.h>
#include <LibGC/Root.h>
#include <LibHTTP/HeaderList.h>
#include <LibRequests/CacheState.h>
#include <LibRequests/Forward.h>
#include <LibRequests/NetworkError.h>
#include <LibRequests/Request.h>
#include <LibRequests/RequestClient.h>
#include <LibRequests/RequestTimingInfo.h>
#include <LibURL/URL.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/Fetch/Engine/Ids.h>
#include <LibWebCommon/Loader/NavigatorCompatibilityMode.h>

namespace Web {

WEB_API String network_error_description(Requests::NetworkError);

// Each agent has a loader of its own, which holds its connections to the RequestServer and its requests, and only its
// thread can use it. The static settings are the process's.
class WEB_API ResourceLoader : public Core::EventReceiver {
    C_OBJECT_ABSTRACT(ResourceLoader)

public:
    static void initialize(GC::Heap&);
    static bool is_initialized();

    // Forgets the loader of this agent, once its requests are stopped.
    static void shut_down();
    static ResourceLoader& the();

    static void set_proxy_autoconfig_url(URL::URL);
    static Optional<URL::URL> const& proxy_autoconfig_url();

    // Route requests through their top-level site's client, falling back to the server with no site
    // for requests without a site or without a client for that site.
    void set_client(Optional<Utf16String> const& top_level_site, NonnullRefPtr<Requests::RequestClient>);

    // How the process of an extension gets a client of the RequestServer of a URL's site, for the requests that use the
    // cookies of the URL's host. It gets none if the extension has no host permission for the URL.
    void set_host_permission_connector(Function<RefPtr<Requests::RequestClient>(URL::URL const&)> connector) { m_host_permission_connector = move(connector); }

    using OnHeadersReceived = Fetch::Engine::NetworkLoader::OnHeadersReceived;
    using OnDataReceived = Fetch::Engine::NetworkLoader::OnDataReceived;
    using OnCachedBodyAvailable = Fetch::Engine::NetworkLoader::OnCachedBodyAvailable;
    using NetworkRequestEnd = Fetch::Engine::NetworkLoader::NetworkRequestEnd;
    using OnComplete = Fetch::Engine::NetworkLoader::OnComplete;

    // A request keeps roots into the heap of the agent that made it.
    void stop_all_requests();
    // See RequestClient::finish_websockets(). All calls on a thread together wait no longer than the time limit.
    void finish_websockets();
    // The browser kills a process that takes 5 seconds to exit.
    static constexpr auto WEBSOCKET_FINISHING_TIME_LIMIT = AK::Duration::from_seconds(3);

    // The callbacks hold the cells they use in roots.
    // The page, if any, decides whether content blocking applies and reads local files.
    RefPtr<Fetch::Engine::NetworkTransportHandle> load(Fetch::Engine::NetworkLoadRequest&, GC::Ptr<Page>, OnHeadersReceived, OnDataReceived, OnCachedBodyAvailable, OnComplete, Requests::RequestClient::TransferLease = Requests::RequestClient::TransferLease::No);

    // These give no client whose RequestServer died.
    RefPtr<Requests::RequestClient> request_client_for(Optional<HTTP::NetworkIsolationKey> const&) const;
    RefPtr<Requests::RequestClient> request_client_for_top_level_site(Optional<Utf16String> const&) const;

    // Calls back at once, or later with the next client if the RequestServer of the last one died. There is no client if
    // none was ever set, or if the next one does not come in time.
    using OnRequestClient = Function<void(RefPtr<Requests::RequestClient>)>;
    void with_request_client(Optional<HTTP::NetworkIsolationKey> const&, OnRequestClient);

    // Sites with clients, excluding the server with no site.
    Vector<Utf16String> top_level_sites() const;
    void disconnect_from_request_server_for_testing();

    void prefetch_dns(GC::Ptr<DOM::Document>, URL::URL const&, URL::URL const& source_url);
    void preconnect(GC::Ptr<DOM::Document>, URL::URL const&, URL::URL const& source_url, HTTP::Cookie::IncludeCredentials);

    // Whether a speculative connection, lookup or prefetch may be made now, which it then counts as made.
    static bool may_make_speculative_request();
    static u64 speculative_requests_for_testing();

    static bool is_preloaded_hsts_host(String const& host);

    // Calls back with true when no RequestServer serves the key's requests.
    void look_up_known_hsts_host(Optional<HTTP::NetworkIsolationKey> const&, String const& host, Function<void(bool is_known)> on_answer);
    void look_up_authentication_entry(Optional<HTTP::NetworkIsolationKey> const&, URL::URL const&, ByteString const& realm, Function<void(Optional<u64> entry_id)> on_answer);
    Function<void()> prompt_for_credentials(Optional<HTTP::NetworkIsolationKey> const&, URL::URL const&, ByteString const& realm, u64 page_id, Function<void(Optional<u64> entry_id)> on_complete);
    void store_url_credentials(Optional<HTTP::NetworkIsolationKey> const&, URL::URL const&, ByteString const& realm);

    // The engine the navigator claims to be. A process-wide setting, readable before the loader exists: the bindings
    // consult it while they build a realm's global object.
    static NavigatorCompatibilityMode navigator_compatibility_mode() { return s_navigator_compatibility_mode; }
    static void set_navigator_compatibility_mode(NavigatorCompatibilityMode);

private:
    explicit ResourceLoader(GC::Heap&);

    RefPtr<Requests::RequestClient>& ensure_client_for(Optional<Utf16String> const& top_level_site);
    RefPtr<Requests::RequestClient> last_client_for(Optional<Utf16String> const& top_level_site) const;

    struct WaitForNextClient {
        Optional<HTTP::NetworkIsolationKey> network_isolation_key;
        OnRequestClient on_client;
    };
    void stop_waiting_for_next_client();

    struct FileLoadResult {
        ReadonlyBytes data;
        NonnullRefPtr<HTTP::HeaderList> response_headers;
        Requests::RequestTimingInfo timing_info {};
    };
    template<typename FileHandler, typename ErrorHandler>
    void handle_file_load_request(Fetch::Engine::NetworkLoadRequest& request, GC::Ptr<Page>, FileHandler on_file, ErrorHandler on_error);
    template<typename ResourceHandler, typename ErrorHandler>
    void handle_about_load_request(Fetch::Engine::NetworkLoadRequest const& request, ResourceHandler on_resource, ErrorHandler on_error);
    template<typename ResourceHandler, typename ErrorHandler>
    void handle_resource_load_request(Fetch::Engine::NetworkLoadRequest const& request, ResourceHandler on_resource, ErrorHandler on_error);

    RefPtr<Requests::Request> start_network_request(Fetch::Engine::NetworkLoadRequest const&, Requests::RequestClient::TransferLease);
    void start_on_next_client(NonnullRefPtr<Requests::Request>, Fetch::Engine::NetworkLoadRequest const&, Requests::RequestClient::TransferLease);
    void finish_network_request(NonnullRefPtr<Requests::Request>);

    struct HostPermissionClient {
        RefPtr<Requests::RequestClient> client;
        HashTable<Requests::Request const*> active_requests;
        RefPtr<Core::Timer> idle_timer;
    };
    RefPtr<Requests::RequestClient> ensure_host_permission_client(URL::URL const&, Utf16String const& site);
    void close_host_permission_client_when_idle(Utf16String const& site);

    GC::Heap& m_heap;
    RefPtr<Requests::RequestClient> m_request_client;
    Optional<MonotonicTime> m_websocket_finishing_deadline;
    HashMap<Utf16String, RefPtr<Requests::RequestClient>> m_site_request_clients;
    Vector<WaitForNextClient> m_waits_for_next_client;
    RefPtr<Core::Timer> m_next_client_time_limit_timer;
    bool m_gave_up_on_next_client { false };
    HashTable<NonnullRefPtr<Requests::Request>> m_active_requests;
    Function<RefPtr<Requests::RequestClient>(URL::URL const&)> m_host_permission_connector;
    HashMap<Utf16String, HostPermissionClient> m_host_permission_clients;

    static Atomic<NavigatorCompatibilityMode, AK::MemoryOrder::memory_order_relaxed> s_navigator_compatibility_mode;
};

// Loads a fetch's network requests through its agent's resource loader, for the fetch's page.
class PageNetworkLoader final : public Fetch::Engine::NetworkLoader {
public:
    [[nodiscard]] static NonnullRefPtr<PageNetworkLoader> create(Page&);

    virtual bool can_load() const override;
    virtual bool content_blocking_enabled_for_url(Optional<URL::URL> const&) const override;
    virtual void did_block_resource(URL::URL const&, Optional<Fetch::Infrastructure::Request::Destination> const&) override;
    virtual RefPtr<Fetch::Engine::NetworkTransportHandle> load(Fetch::Engine::NetworkLoadRequest&, OnHeadersReceived, OnDataReceived, OnCachedBodyAvailable, OnComplete, Requests::RequestClient::TransferLease) override;

private:
    explicit PageNetworkLoader(Page&);

    GC::Root<Page> m_page;
};

}
