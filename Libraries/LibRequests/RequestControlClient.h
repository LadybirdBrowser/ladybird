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

    Function<void(Vector<NetworkUsage>, u64 interval_microseconds)> on_network_usage;
    Function<void(ByteString const& host, u16 port, ByteString const& fingerprint, CertificateError, ByteString const& details)> on_rejected_certificate;
    Function<void(int client_id)> on_client_disconnected;
    Function<String(int client_id, URL::URL const&, Optional<HTTP::Cookie::PartitionContext> const&, HTTP::Cookie::SameSiteContext)> on_retrieve_http_cookie;
    Function<bool(int client_id, String const& host)> on_look_up_known_hsts_host;
    Function<void(int client_id, URL::URL const&, Optional<HTTP::Cookie::PartitionContext> const&, HTTP::Cookie::SameSiteContext, Vector<HTTP::Cookie::ParsedCookie> const&, Optional<HTTP::HSTS::ParsedHSTSPolicy> const&)> on_store_response_cookies_and_hsts_policy;
    Function<void()> on_request_server_died;
    Function<void(u64 size)> on_disk_cache_size_changed;
    // A request that the webRequest listeners of extensions may see is about to start. The request waits until the
    // callback is called once with what the listeners decided: whether to cancel it, and where to redirect it.
    using DecideWebRequest = Function<void(bool cancel, Optional<URL::URL> redirect_url)>;
    Function<void(int client_id, URL::URL const&, ByteString const& method, ByteString const& resource_type, Optional<URL::URL> const& document_url, DecideWebRequest)> on_web_request_will_start;

private:
    virtual void die() override;

    virtual void network_usage(Vector<NetworkUsage> usage, u64 interval_microseconds) override;
    virtual void rejected_certificate(ByteString host, u16 port, ByteString fingerprint, CertificateError, ByteString details) override;
    virtual void client_disconnected(int client_id) override;
    virtual void retrieve_http_cookie(int client_id, u64 request_id, RequestServer::RequestType request_type, u64 cookie_request_id, URL::URL url, Optional<HTTP::Cookie::PartitionContext> partition_context, HTTP::Cookie::SameSiteContext same_site_context) override;
    virtual void look_up_known_hsts_host(int client_id, u64 lookup_id, String host) override;
    virtual void web_request_will_start(int client_id, u64 web_request_id, URL::URL url, ByteString method, ByteString resource_type, Optional<URL::URL> document_url) override;
    virtual void store_response_cookies_and_hsts_policy(int client_id, u64 request_id, u64 store_request_id, URL::URL url, Optional<HTTP::Cookie::PartitionContext> partition_context, HTTP::Cookie::SameSiteContext same_site_context, Vector<HTTP::Cookie::ParsedCookie> cookies, Optional<HTTP::HSTS::ParsedHSTSPolicy> hsts_policy) override;
    virtual void estimated_cache_size(u64 cache_size_estimation_id, CacheSizes sizes) override;
    virtual void removed_cache_entries(u64 clear_cache_request_id) override;
    virtual void disk_cache_size_changed(u64 size) override;
    virtual void retrieved_cache_access_profile(u64 access_profile_request_id, Vector<CacheAccessBucket> buckets) override;
    virtual void request_adopter_designated(u64 designation_id) override;
    virtual void response_body_prefix_read(u64 read_id, Optional<ByteBuffer> prefix, Optional<RequestTimingInfo>) override;
    virtual void resolve_host_with_system_resolver(u64 resolution_id, ByteString host, bool ipv6) override;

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
};

}
