/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <LibCore/Promise.h>
#include <LibHTTP/Cookie/Cookie.h>
#include <LibHTTP/Cookie/ParsedCookie.h>
#include <LibHTTP/HSTS/ParsedHSTSPolicy.h>
#include <LibIPC/ConnectionToServer.h>
#include <LibRequests/CacheSizes.h>
#include <LibRequests/NetworkUsage.h>
#include <LibRequests/RequestTransferLease.h>
#include <RequestServer/IsPrivate.h>
#include <RequestServer/RequestServerControlClientEndpoint.h>
#include <RequestServer/RequestServerControlEndpoint.h>

namespace Requests {

// The control plane of RequestServer, spoken only by the process that launched it.
class RequestControlClient final
    : public IPC::ConnectionToServer<RequestServerControlClientEndpoint, RequestServerControlEndpoint>
    , public RequestServerControlClientEndpoint {
    C_OBJECT_ABSTRACT(RequestControlClient)

public:
    explicit RequestControlClient(NonnullOwnPtr<IPC::Transport>);
    virtual ~RequestControlClient() override;

    NonnullRefPtr<Core::Promise<CacheSizes>> estimate_cache_size_accessed_since(UnixDateTime since);
    NonnullRefPtr<Core::Promise<Empty>> clear_cache(UnixDateTime since);
    NonnullRefPtr<Core::Promise<Vector<CacheAccessBucket>>> retrieve_cache_access_profile(AK::Duration granularity);
    // Resolves once RequestServer has handled the designation.
    NonnullRefPtr<Core::Promise<Empty>> designate_request_adopter(RequestTransferLeaseKey, int adopter_client_id);
    struct ResponseBodyPrefix {
        Optional<ByteBuffer> bytes;
        Optional<RequestTimingInfo> timing_info;
    };
    // Leaves the bytes for the process that adopts the body.
    NonnullRefPtr<Core::Promise<ResponseBodyPrefix>> read_response_body_prefix(RequestTransferLeaseKey, u32 byte_count);
    // Resolves with the preferred way to ask the DNS server at the host, see detect_dns_server() of the endpoint.
    NonnullRefPtr<Core::Promise<ByteString>> detect_dns_server(ByteString host, u16 port);

    struct Authorization {
        ByteString value;
        u64 entry_id { 0 };
    };

    Function<void(Vector<NetworkUsage>, u64 interval_microseconds)> on_network_usage;
    Function<void(ByteString const& host, u16 port, ByteString const& fingerprint, CertificateError, ByteString const& details)> on_rejected_certificate;
    Function<void(int client_id)> on_client_disconnected;
    Function<String(int client_id, URL::URL const&, Optional<HTTP::Cookie::PartitionContext> const&, HTTP::Cookie::SameSiteContext)> on_retrieve_http_cookie;
    Function<bool(int client_id, String const& host)> on_look_up_known_hsts_host;
    Function<Optional<Authorization>(int client_id, URL::URL const&, Optional<HTTP::Cookie::PartitionContext> const&, Optional<ByteString> const& realm)> on_retrieve_authorization;
    Function<Optional<u64>(int client_id, URL::URL const&, Optional<HTTP::Cookie::PartitionContext> const&, ByteString const& realm)> on_look_up_authentication_entry;
    Function<void(int client_id, URL::URL const&, Optional<HTTP::Cookie::PartitionContext> const&, ByteString const& realm, u64 entry_id)> on_reject_authentication_entry;
    Function<void(int client_id, u64 prompt_id, u64 page_id, URL::URL const&, Optional<HTTP::Cookie::PartitionContext> const&, ByteString const& realm, Function<void(Optional<u64> entry_id)> on_complete)> on_prompt_for_credentials;
    Function<void(int client_id, u64 prompt_id)> on_close_prompt_for_credentials;
    Function<void(int client_id, URL::URL const&, Optional<HTTP::Cookie::PartitionContext> const&, ByteString const& realm)> on_store_url_credentials;
    Function<void(int client_id, URL::URL const&, Optional<HTTP::Cookie::PartitionContext> const&, HTTP::Cookie::SameSiteContext, Vector<HTTP::Cookie::ParsedCookie> const&, Optional<HTTP::HSTS::ParsedHSTSPolicy> const&)> on_store_response_cookies_and_hsts_policy;
    Function<void()> on_request_server_died;
    Function<void(u64 size)> on_disk_cache_size_changed;
    // What the webRequest listeners of extensions decided for a request: whether to cancel it, where to redirect it,
    // and the headers that replace those of the request, before it starts, or of its response.
    struct WebRequestDecision {
        bool cancel { false };
        Optional<URL::URL> redirect_url;
        // The body and the MIME type that answer the request in place of the network, for a redirect to a data: URL.
        Optional<ByteBuffer> response_body;
        ByteString response_content_type;
        Optional<Vector<HTTP::Header>> headers;
        // What the UI process names the request with, which it gets back with the headers of the response.
        u64 extension_request_id { 0 };
        // The filter that the response body is to go through, see filter_response_body() of the endpoint.
        Optional<u64> response_body_filter_id {};
        // The credentials to send the request with once more, in answer to a 401 response, see decided_web_request()
        // of the endpoint. They are secrets: never logged, nor sent to a process of pages.
        Optional<ByteString> supplied_username {};
        ByteString supplied_password {};
    };
    using DecideWebRequest = Function<void(WebRequestDecision)>;
    // A request that the webRequest listeners of extensions may see is about to start, or the headers of its response
    // arrived. The request waits until the callback is called once with what the listeners decided.
    Function<void(int client_id, Optional<u64> page_id, u64 web_request_id, u64 web_request_chain_id, URL::URL const&, ByteString const& method, ByteString const& resource_type, Optional<URL::URL> const& document_url, Optional<u64> document_namespace_id, Optional<u64> document_local_id, Optional<Vector<ByteString>> request_body_form_data, Optional<ByteBuffer> request_body_bytes, u64 request_body_size, Optional<ByteString> request_body_error, DecideWebRequest)> on_web_request_will_start;
    Function<void(int client_id, Optional<u64> page_id, u64 web_request_id, u64 extension_request_id, URL::URL const&, ByteString const& method, ByteString const& resource_type, Optional<URL::URL> const& document_url, Optional<u64> document_namespace_id, Optional<u64> document_local_id, Vector<HTTP::Header> const& request_headers, DecideWebRequest)> on_web_request_will_send_headers;
    Function<void(int client_id, Optional<u64> page_id, u64 web_request_id, u64 extension_request_id, URL::URL const&, ByteString const& method, ByteString const& resource_type, Optional<URL::URL> const& document_url, Optional<u64> document_namespace_id, Optional<u64> document_local_id, u32 status_code, ByteString const& status_line, ByteString const& ip, Vector<HTTP::Header> const& response_headers, bool from_cache, bool takes_supplied_credentials, DecideWebRequest)> on_web_request_headers_received;
    // A request whose start the webRequest listeners of extensions saw finished, with the error it failed with, if any.
    Function<void(int client_id, Optional<u64> page_id, u64 extension_request_id, URL::URL const&, ByteString const& method, ByteString const& resource_type, Optional<URL::URL> const& document_url, Optional<u64> document_namespace_id, Optional<u64> document_local_id, u32 status_code, ByteString const& status_line, ByteString const& ip, Vector<HTTP::Header> const& response_headers, Optional<NetworkError>, bool was_stopped, u64 awaited_web_request_id, bool from_cache)> on_web_request_finished;
    // The body of a response that the UI process filters, see filter_response_body() of the endpoint.
    Function<void(u64 filter_id, ByteBuffer)> on_response_body_filter_data;
    Function<void(u64 filter_id)> on_response_body_filter_finished;
    Function<void(u64 filter_id, u8 reason)> on_response_body_filter_failed;

private:
    virtual void die() override;

    virtual void network_usage(Vector<NetworkUsage> usage, u64 interval_microseconds) override;
    virtual void rejected_certificate(ByteString host, u16 port, ByteString fingerprint, CertificateError, ByteString details) override;
    virtual void client_disconnected(int client_id) override;
    virtual void retrieve_http_cookie(int client_id, u64 request_id, RequestServer::RequestType request_type, u64 cookie_request_id, URL::URL url, Optional<HTTP::Cookie::PartitionContext> partition_context, HTTP::Cookie::SameSiteContext same_site_context, bool wants_authorization, Optional<ByteString> authentication_realm) override;
    virtual void look_up_known_hsts_host(int client_id, u64 lookup_id, String host) override;
    virtual void look_up_authentication_entry(int client_id, u64 lookup_id, URL::URL url, Optional<HTTP::Cookie::PartitionContext> partition_context, ByteString realm) override;
    virtual void prompt_for_credentials(int client_id, u64 prompt_id, u64 page_id, URL::URL url, Optional<HTTP::Cookie::PartitionContext> partition_context, ByteString realm) override;
    virtual void close_prompt_for_credentials(int client_id, u64 prompt_id) override;
    virtual void store_url_credentials(int client_id, URL::URL url, Optional<HTTP::Cookie::PartitionContext> partition_context, ByteString realm) override;
    virtual void web_request_will_start(int client_id, Optional<u64> page_id, u64 web_request_id, u64 web_request_chain_id, URL::URL url, ByteString method, ByteString resource_type, Optional<URL::URL> document_url, Optional<u64> document_namespace_id, Optional<u64> document_local_id, Optional<Vector<ByteString>> request_body_form_data, Optional<ByteBuffer> request_body_bytes, u64 request_body_size, Optional<ByteString> request_body_error) override;
    virtual void web_request_will_send_headers(int client_id, Optional<u64> page_id, u64 web_request_id, u64 extension_request_id, URL::URL url, ByteString method, ByteString resource_type, Optional<URL::URL> document_url, Optional<u64> document_namespace_id, Optional<u64> document_local_id, Vector<HTTP::Header> request_headers) override;
    virtual void web_request_headers_received(int client_id, Optional<u64> page_id, u64 web_request_id, u64 extension_request_id, URL::URL url, ByteString method, ByteString resource_type, Optional<URL::URL> document_url, Optional<u64> document_namespace_id, Optional<u64> document_local_id, u32 status_code, ByteString status_line, ByteString ip, Vector<HTTP::Header> response_headers, bool from_cache, bool takes_supplied_credentials) override;
    virtual void web_request_finished(int client_id, Optional<u64> page_id, u64 extension_request_id, URL::URL url, ByteString method, ByteString resource_type, Optional<URL::URL> document_url, Optional<u64> document_namespace_id, Optional<u64> document_local_id, u32 status_code, ByteString status_line, ByteString ip, Vector<HTTP::Header> response_headers, Optional<NetworkError> network_error, bool was_stopped, u64 awaited_web_request_id, bool from_cache) override;
    DecideWebRequest decide_web_request(u64 web_request_id);
    virtual void response_body_filter_data(u64 filter_id, ByteBuffer data) override;
    virtual void response_body_filter_finished(u64 filter_id) override;
    virtual void response_body_filter_failed(u64 filter_id, u8 reason) override;
    virtual void store_response_cookies_and_hsts_policy(int client_id, u64 request_id, u64 store_request_id, URL::URL url, Optional<HTTP::Cookie::PartitionContext> partition_context, HTTP::Cookie::SameSiteContext same_site_context, Vector<HTTP::Cookie::ParsedCookie> cookies, Optional<HTTP::HSTS::ParsedHSTSPolicy> hsts_policy, Optional<u64> rejected_authentication_entry_id, Optional<ByteString> rejected_authentication_realm) override;
    virtual void reject_authentication_entry(int client_id, URL::URL url, Optional<HTTP::Cookie::PartitionContext> partition_context, ByteString realm, u64 entry_id) override;
    virtual void estimated_cache_size(u64 cache_size_estimation_id, CacheSizes sizes) override;
    virtual void removed_cache_entries(u64 clear_cache_request_id) override;
    virtual void disk_cache_size_changed(u64 size) override;
    virtual void retrieved_cache_access_profile(u64 access_profile_request_id, Vector<CacheAccessBucket> buckets) override;
    virtual void request_adopter_designated(u64 designation_id) override;
    virtual void response_body_prefix_read(u64 read_id, Optional<ByteBuffer> prefix, Optional<RequestTimingInfo>) override;
    virtual void resolve_host_with_system_resolver(u64 resolution_id, ByteString host, bool ipv6) override;
    virtual void detected_dns_server(u64 detection_id, ByteString server) override;

    HashMap<u64, NonnullRefPtr<Core::Promise<CacheSizes>>> m_pending_cache_size_estimations;
    u64 m_next_cache_size_estimation_id { 0 };

    HashMap<u64, NonnullRefPtr<Core::Promise<Empty>>> m_pending_clear_cache_requests;
    u64 m_next_clear_cache_request_id { 0 };

    HashMap<u64, NonnullRefPtr<Core::Promise<Vector<CacheAccessBucket>>>> m_pending_cache_access_profile_requests;
    u64 m_next_cache_access_profile_request_id { 0 };

    HashMap<u64, NonnullRefPtr<Core::Promise<Empty>>> m_pending_adopter_designations;
    u64 m_next_adopter_designation_id { 0 };

    HashMap<u64, NonnullRefPtr<Core::Promise<ResponseBodyPrefix>>> m_pending_response_body_prefix_reads;
    u64 m_next_response_body_prefix_read_id { 0 };

    HashMap<u64, NonnullRefPtr<Core::Promise<ByteString>>> m_pending_dns_server_detections;
    u64 m_next_dns_server_detection_id { 0 };
};

}
