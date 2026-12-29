/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Time.h>
#include <LibCore/ElapsedTimer.h>
#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/HoldsNoCellEdges.h>
#include <LibHTTP/Cache/CacheMode.h>
#include <LibHTTP/Cookie/Cookie.h>
#include <LibHTTP/Cookie/IncludeCredentials.h>
#include <LibHTTP/HeaderList.h>
#include <LibHTTP/NetworkIsolationKey.h>
#include <LibURL/URL.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/Page/PageId.h>
#include <LibWebCommon/ReferrerPolicy/ReferrerPolicy.h>

namespace Web::Fetch::Engine {

// What the network step asks a network loader to load.
class FETCH_API NetworkLoadRequest {
public:
    GC_HOLDS_NO_CELL_EDGES;

    explicit NetworkLoadRequest(NonnullRefPtr<HTTP::HeaderList> headers)
        : m_headers(move(headers))
    {
    }

    Optional<URL::URL> const& url() const { return m_url; }
    void set_url(Optional<URL::URL> url) { m_url = move(url); }

    ByteString const& method() const { return m_method; }
    void set_method(ByteString const& method) { m_method = method; }

    ByteBuffer const& body() const { return m_body; }
    void set_body(ByteBuffer body) { m_body = move(body); }

    HTTP::CacheMode cache_mode() const { return m_cache_mode; }
    void set_cache_mode(HTTP::CacheMode cache_mode) { m_cache_mode = cache_mode; }

    HTTP::Cookie::IncludeCredentials include_credentials() const { return m_include_credentials; }
    void set_include_credentials(HTTP::Cookie::IncludeCredentials include_credentials) { m_include_credentials = include_credentials; }

    // Whether a 401 response to the request may be answered with credentials, by the rules of Fetch.
    bool allows_http_authentication() const { return m_allows_http_authentication; }
    void set_allows_http_authentication(bool allows_http_authentication) { m_allows_http_authentication = allows_http_authentication; }

    Optional<Fetch::Infrastructure::Request::InitiatorType> const& initiator_type() const { return m_initiator_type; }
    void set_initiator_type(Optional<Fetch::Infrastructure::Request::InitiatorType> initiator_type) { m_initiator_type = move(initiator_type); }

    Optional<Fetch::Infrastructure::Request::Destination> const& destination() const { return m_destination; }
    void set_destination(Optional<Fetch::Infrastructure::Request::Destination> destination) { m_destination = move(destination); }

    Fetch::Infrastructure::Request::Mode request_mode() const { return m_request_mode; }
    void set_request_mode(Fetch::Infrastructure::Request::Mode request_mode) { m_request_mode = request_mode; }

    ReferrerPolicy::ReferrerPolicy referrer_policy() const { return m_referrer_policy; }
    void set_referrer_policy(ReferrerPolicy::ReferrerPolicy referrer_policy) { m_referrer_policy = referrer_policy; }

    bool is_navigation_request() const { return m_is_navigation_request; }
    void set_is_navigation_request(bool is_navigation_request) { m_is_navigation_request = is_navigation_request; }

    Fetch::Infrastructure::Request::Priority priority() const { return m_priority; }
    void set_priority(Fetch::Infrastructure::Request::Priority priority) { m_priority = priority; }

    // Whether the request uses the cookies of its URL's host because its origin may read the URL as its own.
    bool uses_host_permission() const { return m_uses_host_permission; }
    void set_uses_host_permission(bool uses_host_permission) { m_uses_host_permission = uses_host_permission; }

    HTTP::Cookie::SameSiteContext same_site_context() const { return m_same_site_context; }
    void set_same_site_context(HTTP::Cookie::SameSiteContext context) { m_same_site_context = context; }

    Optional<HTTP::NetworkIsolationKey> const& network_isolation_key() const { return m_network_isolation_key; }
    void set_network_isolation_key(Optional<HTTP::NetworkIsolationKey> network_isolation_key) { m_network_isolation_key = move(network_isolation_key); }

    Optional<u64> authentication_entry_id() const { return m_authentication_entry_id; }
    void set_authentication_entry_id(Optional<u64> entry_id) { m_authentication_entry_id = entry_id; }

    Optional<URL::URL> const& source_url() const { return m_source_url; }
    void set_source_url(URL::URL source_url) { m_source_url = move(source_url); }

    // The type of the request as the webRequest API of extensions names it, or empty for a request that extensions do
    // not see, and the URL of the document that the request is for, if any.
    StringView web_request_type() const { return m_web_request_type; }
    void set_web_request_type(StringView type) { m_web_request_type = type; }
    u64 redirect_chain_id() const { return m_redirect_chain_id; }
    void set_redirect_chain_id(u64 id) { m_redirect_chain_id = id; }
    Optional<URL::URL> const& web_request_document_url() const { return m_web_request_document_url; }
    void set_web_request_document_url(Optional<URL::URL> url) { m_web_request_document_url = move(url); }

    Optional<URL::URL> const& top_level_creation_url() const { return m_top_level_creation_url; }
    void set_top_level_creation_url(Optional<URL::URL> url) { m_top_level_creation_url = move(url); }

    // The URL whose response redirected the request here, if one did.
    Optional<URL::URL> const& url_that_redirected() const { return m_url_that_redirected; }
    void set_url_that_redirected(Optional<URL::URL> url) { m_url_that_redirected = move(url); }

    void start_timer() { m_load_timer.start(); }
    AK::Duration load_time() const { return m_load_timer.elapsed_time(); }

    // The Document of the Window that makes the request, if the request's client is one that this process hosts.
    Optional<HTML::CrossProcessId> const& client_document_id() const { return m_client_document_id; }
    void set_client_document_id(Optional<HTML::CrossProcessId> document_id) { m_client_document_id = document_id; }

    // Whether the request has the origin of its URL, which its client does not have.
    bool has_origin_of_url_unlike_client() const { return m_has_origin_of_url_unlike_client; }
    void set_has_origin_of_url_unlike_client(bool value) { m_has_origin_of_url_unlike_client = value; }

    Optional<PageId> originating_page_id() const { return m_originating_page_id; }
    void set_originating_page_id(Optional<PageId> page_id) { m_originating_page_id = page_id; }

    HTTP::HeaderList const& headers() const { return m_headers; }

private:
    Optional<URL::URL> m_url;
    ByteString m_method { "GET" };
    NonnullRefPtr<HTTP::HeaderList> m_headers;
    ByteBuffer m_body;
    Core::ElapsedTimer m_load_timer;
    Optional<PageId> m_originating_page_id;
    HTTP::CacheMode m_cache_mode { HTTP::CacheMode::Default };
    HTTP::Cookie::IncludeCredentials m_include_credentials { HTTP::Cookie::IncludeCredentials::Yes };
    bool m_allows_http_authentication { false };
    Optional<Fetch::Infrastructure::Request::InitiatorType> m_initiator_type;
    Optional<Fetch::Infrastructure::Request::Destination> m_destination;
    Fetch::Infrastructure::Request::Mode m_request_mode { Fetch::Infrastructure::Request::Mode::NoCORS };
    ReferrerPolicy::ReferrerPolicy m_referrer_policy { ReferrerPolicy::DEFAULT_REFERRER_POLICY };
    bool m_is_navigation_request { false };
    bool m_uses_host_permission { false };
    Optional<URL::URL> m_url_that_redirected;
    Fetch::Infrastructure::Request::Priority m_priority { Fetch::Infrastructure::Request::Priority::Auto };
    Optional<URL::URL> m_source_url;
    StringView m_web_request_type;
    Optional<URL::URL> m_web_request_document_url;
    u64 m_redirect_chain_id { 0 };
    Optional<URL::URL> m_top_level_creation_url;
    HTTP::Cookie::SameSiteContext m_same_site_context;
    Optional<HTTP::NetworkIsolationKey> m_network_isolation_key;
    Optional<u64> m_authentication_entry_id;
    Optional<HTML::CrossProcessId> m_client_document_id;
    bool m_has_origin_of_url_unlike_client { false };
};

}
