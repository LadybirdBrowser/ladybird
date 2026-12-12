/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibCore/Socket.h>
#include <LibRequests/RequestControlClient.h>
#include <LibThreading/ThreadPool.h>

namespace Requests {

RequestControlClient::RequestControlClient(NonnullOwnPtr<IPC::Transport> transport)
    : IPC::ConnectionToServer<RequestServerControlClientEndpoint, RequestServerControlEndpoint>(*this, move(transport))
{
}

RequestControlClient::~RequestControlClient() = default;

void RequestControlClient::die()
{
    for (auto& [id, promise] : m_pending_cache_size_estimations)
        promise->reject(Error::from_string_literal("RequestServer process died"));
    for (auto& [id, promise] : m_pending_clear_cache_requests)
        promise->reject(Error::from_string_literal("RequestServer process died"));
    for (auto& [id, promise] : m_pending_cache_access_profile_requests)
        promise->reject(Error::from_string_literal("RequestServer process died"));
    for (auto& [id, promise] : m_pending_dns_server_detections)
        promise->reject(Error::from_string_literal("RequestServer process died"));

    m_pending_cache_size_estimations.clear();
    m_pending_clear_cache_requests.clear();
    m_pending_cache_access_profile_requests.clear();
    m_pending_dns_server_detections.clear();

    if (!m_pending_adopter_designations.is_empty()) {
        Core::deferred_invoke([pending_adopter_designations = move(m_pending_adopter_designations)] {
            for (auto& [id, promise] : pending_adopter_designations)
                promise->reject(Error::from_string_literal("RequestServer process died"));
        });
    }

    if (!m_pending_response_body_prefix_reads.is_empty()) {
        Core::deferred_invoke([pending_response_body_prefix_reads = move(m_pending_response_body_prefix_reads)] {
            for (auto& [id, promise] : pending_response_body_prefix_reads)
                promise->reject(Error::from_string_literal("RequestServer process died"));
        });
    }

    if (auto request_server_died_callback = move(on_request_server_died)) {
        Core::deferred_invoke([request_server_died_callback = move(request_server_died_callback)]() mutable {
            request_server_died_callback();
        });
    }
}

void RequestControlClient::network_usage(Vector<NetworkUsage> usage, u64 interval_microseconds)
{
    if (on_network_usage)
        on_network_usage(move(usage), interval_microseconds);
}

void RequestControlClient::rejected_certificate(ByteString host, u16 port, ByteString fingerprint, CertificateError errors, ByteString details)
{
    if (on_rejected_certificate)
        on_rejected_certificate(host, port, fingerprint, errors, details);
}

void RequestControlClient::client_disconnected(int client_id)
{
    if (on_client_disconnected)
        on_client_disconnected(client_id);
}

void RequestControlClient::retrieve_http_cookie(int client_id, u64 request_id, RequestServer::RequestType request_type, u64 cookie_request_id, URL::URL url, Optional<HTTP::Cookie::PartitionContext> partition_context, HTTP::Cookie::SameSiteContext same_site_context, bool wants_authorization, Optional<ByteString> authentication_realm)
{
    String cookie;

    if (on_retrieve_http_cookie)
        cookie = on_retrieve_http_cookie(client_id, url, partition_context, same_site_context);

    Optional<Authorization> authorization;
    if (wants_authorization && on_retrieve_authorization)
        authorization = on_retrieve_authorization(client_id, url, partition_context, authentication_realm);

    if (authorization.has_value())
        async_retrieved_http_cookie(client_id, request_id, request_type, cookie_request_id, cookie, move(authorization->value), authorization->entry_id);
    else
        async_retrieved_http_cookie(client_id, request_id, request_type, cookie_request_id, cookie, {}, {});
}

RequestControlClient::DecideWebRequest RequestControlClient::decide_web_request(u64 web_request_id)
{
    return [weak_this = make_weak_ptr<RequestControlClient>(), web_request_id](WebRequestDecision decision) {
        auto self = weak_this.strong_ref();
        if (!self)
            return;
        if (decision.response_body_filter_id.has_value())
            self->async_filter_response_body(web_request_id, *decision.response_body_filter_id);
        auto replaces_headers = decision.headers.has_value();
        auto headers = move(decision.headers).value_or({});
        self->async_decided_web_request(web_request_id, decision.cancel, move(decision.redirect_url), move(decision.response_body), move(decision.response_content_type), replaces_headers, move(headers), decision.extension_request_id, move(decision.supplied_username), move(decision.supplied_password));
    };
}

void RequestControlClient::web_request_will_start(int client_id, Optional<u64> page_id, u64 web_request_id, u64 web_request_chain_id, URL::URL url, ByteString method, ByteString resource_type, Optional<URL::URL> document_url, Optional<u64> document_namespace_id, Optional<u64> document_local_id, Optional<Vector<ByteString>> request_body_form_data, Optional<ByteBuffer> request_body_bytes, u64 request_body_size, Optional<ByteString> request_body_error)
{
    auto decide = decide_web_request(web_request_id);
    if (!on_web_request_will_start) {
        decide({});
        return;
    }
    on_web_request_will_start(client_id, page_id, web_request_id, web_request_chain_id, url, method, resource_type, document_url, document_namespace_id, document_local_id, move(request_body_form_data), move(request_body_bytes), request_body_size, move(request_body_error), move(decide));
}

void RequestControlClient::web_request_will_send_headers(int client_id, Optional<u64> page_id, u64 web_request_id, u64 extension_request_id, URL::URL url, ByteString method, ByteString resource_type, Optional<URL::URL> document_url, Optional<u64> document_namespace_id, Optional<u64> document_local_id, Vector<HTTP::Header> request_headers)
{
    auto decide = decide_web_request(web_request_id);
    if (!on_web_request_will_send_headers) {
        decide({});
        return;
    }
    on_web_request_will_send_headers(client_id, page_id, web_request_id, extension_request_id, url, method, resource_type, document_url, document_namespace_id, document_local_id, request_headers, move(decide));
}

void RequestControlClient::web_request_finished(int client_id, Optional<u64> page_id, u64 extension_request_id, URL::URL url, ByteString method, ByteString resource_type, Optional<URL::URL> document_url, Optional<u64> document_namespace_id, Optional<u64> document_local_id, u32 status_code, ByteString status_line, ByteString ip, Vector<HTTP::Header> response_headers, Optional<NetworkError> network_error, bool was_stopped, u64 awaited_web_request_id, bool from_cache)
{
    if (on_web_request_finished)
        on_web_request_finished(client_id, page_id, extension_request_id, url, method, resource_type, document_url, document_namespace_id, document_local_id, status_code, status_line, ip, response_headers, network_error, was_stopped, awaited_web_request_id, from_cache);
}

void RequestControlClient::web_request_headers_received(int client_id, Optional<u64> page_id, u64 web_request_id, u64 extension_request_id, URL::URL url, ByteString method, ByteString resource_type, Optional<URL::URL> document_url, Optional<u64> document_namespace_id, Optional<u64> document_local_id, u32 status_code, ByteString status_line, ByteString ip, Vector<HTTP::Header> response_headers, bool from_cache, bool takes_supplied_credentials)
{
    auto decide = decide_web_request(web_request_id);
    if (!on_web_request_headers_received) {
        decide({});
        return;
    }
    on_web_request_headers_received(client_id, page_id, web_request_id, extension_request_id, url, method, resource_type, document_url, document_namespace_id, document_local_id, status_code, status_line, ip, response_headers, from_cache, takes_supplied_credentials, move(decide));
}

// NB: The UI process only gets these for filters that it asked for, which have their handlers set up first.
void RequestControlClient::response_body_filter_data(u64 filter_id, ByteBuffer data)
{
    if (on_response_body_filter_data)
        on_response_body_filter_data(filter_id, move(data));
}

void RequestControlClient::response_body_filter_finished(u64 filter_id)
{
    if (on_response_body_filter_finished)
        on_response_body_filter_finished(filter_id);
}

void RequestControlClient::response_body_filter_failed(u64 filter_id, u8 reason)
{
    if (on_response_body_filter_failed)
        on_response_body_filter_failed(filter_id, reason);
}

void RequestControlClient::look_up_known_hsts_host(int client_id, u64 lookup_id, String host)
{
    auto is_known = on_look_up_known_hsts_host ? on_look_up_known_hsts_host(client_id, host) : true;
    async_looked_up_known_hsts_host(client_id, lookup_id, is_known);
}

void RequestControlClient::look_up_authentication_entry(int client_id, u64 lookup_id, URL::URL url, Optional<HTTP::Cookie::PartitionContext> partition_context, ByteString realm)
{
    Optional<u64> entry_id;
    if (on_look_up_authentication_entry)
        entry_id = on_look_up_authentication_entry(client_id, url, partition_context, realm);
    async_looked_up_authentication_entry(client_id, lookup_id, entry_id);
}

void RequestControlClient::prompt_for_credentials(int client_id, u64 prompt_id, u64 page_id, URL::URL url, Optional<HTTP::Cookie::PartitionContext> partition_context, ByteString realm)
{
    if (!on_prompt_for_credentials) {
        async_prompted_for_credentials(client_id, prompt_id, {});
        return;
    }
    on_prompt_for_credentials(client_id, prompt_id, page_id, url, partition_context, realm, [weak_this = make_weak_ptr<RequestControlClient>(), client_id, prompt_id](Optional<u64> entry_id) {
        if (auto self = weak_this.strong_ref(); self && self->is_open())
            self->async_prompted_for_credentials(client_id, prompt_id, entry_id);
    });
}

void RequestControlClient::close_prompt_for_credentials(int client_id, u64 prompt_id)
{
    if (on_close_prompt_for_credentials)
        on_close_prompt_for_credentials(client_id, prompt_id);
}

void RequestControlClient::store_url_credentials(int client_id, URL::URL url, Optional<HTTP::Cookie::PartitionContext> partition_context, ByteString realm)
{
    if (on_store_url_credentials)
        on_store_url_credentials(client_id, url, partition_context, realm);
}

// RequestServer gives up on a system lookup once it has waited this long for the answer, the same deadline that its
// DNS::Resolver sets for a system resolution.
static constexpr auto SYSTEM_LOOKUP_DEADLINE = AK::Duration::from_seconds(15);

void RequestControlClient::resolve_host_with_system_resolver(u64 resolution_id, ByteString host, bool ipv6)
{
    // getaddrinfo() blocks, for as long as the lookup takes, so it runs on a worker, and the answer goes back to
    // RequestServer from this thread.
    auto queued_at = MonotonicTime::now();
    Threading::ThreadPool::for_name_resolution().submit([weak_this = make_weak_ptr<RequestControlClient>(), resolution_id, host = move(host), ipv6, queued_at, event_loop = Core::EventLoop::current_weak()] mutable {
        // A lookup that waited in the queue past the deadline has no one left to answer, so it isn't made, and
        // RequestServer gets a failure for it, which it drops.
        Optional<Vector<ByteString>> addresses;
        Optional<ByteString> canonical_name;
        if (MonotonicTime::now() - queued_at < SYSTEM_LOOKUP_DEADLINE) {
            auto family = ipv6 ? Core::Socket::AddressFamily::IPv6Only : Core::Socket::AddressFamily::IPv4Only;
            auto addresses_or_error = Core::Socket::look_up_host(host, Core::Socket::SocketType::Stream, family, &canonical_name);
            if (!addresses_or_error.is_error()) {
                addresses = Vector<ByteString> {};
                for (auto const& address : addresses_or_error.value())
                    address.visit([&](auto const& address) { addresses->append(ByteString::formatted("{}", address)); });
            }
        }

        event_loop->deferred_invoke([weak_this = move(weak_this), resolution_id, addresses = move(addresses), canonical_name = move(canonical_name)] mutable {
            if (auto self = weak_this.strong_ref())
                self->async_resolved_host_with_system_resolver(resolution_id, move(addresses), move(canonical_name));
        });
    });
}

void RequestControlClient::store_response_cookies_and_hsts_policy(int client_id, u64 request_id, u64 store_request_id, URL::URL url, Optional<HTTP::Cookie::PartitionContext> partition_context, HTTP::Cookie::SameSiteContext same_site_context, Vector<HTTP::Cookie::ParsedCookie> cookies, Optional<HTTP::HSTS::ParsedHSTSPolicy> hsts_policy, Optional<u64> rejected_authentication_entry_id, Optional<ByteString> rejected_authentication_realm)
{
    if (on_store_response_cookies_and_hsts_policy)
        on_store_response_cookies_and_hsts_policy(client_id, url, partition_context, same_site_context, cookies, hsts_policy);
    if (rejected_authentication_entry_id.has_value() && rejected_authentication_realm.has_value() && on_reject_authentication_entry)
        on_reject_authentication_entry(client_id, url, partition_context, *rejected_authentication_realm, *rejected_authentication_entry_id);

    async_stored_response_cookies_and_hsts_policy(client_id, request_id, store_request_id);
}

void RequestControlClient::reject_authentication_entry(int client_id, URL::URL url, Optional<HTTP::Cookie::PartitionContext> partition_context, ByteString realm, u64 entry_id)
{
    if (on_reject_authentication_entry)
        on_reject_authentication_entry(client_id, url, partition_context, realm, entry_id);
}

NonnullRefPtr<Core::Promise<CacheSizes>> RequestControlClient::estimate_cache_size_accessed_since(UnixDateTime since)
{
    auto promise = Core::Promise<CacheSizes>::construct();

    auto cache_size_estimation_id = m_next_cache_size_estimation_id++;
    m_pending_cache_size_estimations.set(cache_size_estimation_id, promise);

    async_estimate_cache_size_accessed_since(cache_size_estimation_id, since);

    return promise;
}

void RequestControlClient::estimated_cache_size(u64 cache_size_estimation_id, CacheSizes sizes)
{
    if (auto promise = m_pending_cache_size_estimations.take(cache_size_estimation_id); promise.has_value())
        (*promise)->resolve(sizes);
}

NonnullRefPtr<Core::Promise<Empty>> RequestControlClient::clear_cache(UnixDateTime since)
{
    auto promise = Core::Promise<Empty>::construct();

    auto clear_cache_request_id = m_next_clear_cache_request_id++;
    m_pending_clear_cache_requests.set(clear_cache_request_id, promise);

    async_remove_cache_entries_accessed_since(clear_cache_request_id, since);

    return promise;
}

void RequestControlClient::removed_cache_entries(u64 clear_cache_request_id)
{
    if (auto promise = m_pending_clear_cache_requests.take(clear_cache_request_id); promise.has_value())
        (*promise)->resolve({});
}

NonnullRefPtr<Core::Promise<Vector<CacheAccessBucket>>> RequestControlClient::retrieve_cache_access_profile(AK::Duration granularity)
{
    auto promise = Core::Promise<Vector<CacheAccessBucket>>::construct();

    auto access_profile_request_id = m_next_cache_access_profile_request_id++;
    m_pending_cache_access_profile_requests.set(access_profile_request_id, promise);

    async_retrieve_cache_access_profile(access_profile_request_id, granularity);

    return promise;
}

void RequestControlClient::retrieved_cache_access_profile(u64 access_profile_request_id, Vector<CacheAccessBucket> buckets)
{
    if (auto promise = m_pending_cache_access_profile_requests.take(access_profile_request_id); promise.has_value())
        (*promise)->resolve(move(buckets));
}

void RequestControlClient::disk_cache_size_changed(u64 size)
{
    if (on_disk_cache_size_changed)
        on_disk_cache_size_changed(size);
}

NonnullRefPtr<Core::Promise<Empty>> RequestControlClient::designate_request_adopter(RequestTransferLeaseKey transfer_lease, int adopter_client_id)
{
    auto promise = Core::Promise<Empty>::construct();
    if (!is_open()) {
        promise->reject(Error::from_string_literal("RequestServer process died"));
        return promise;
    }

    auto designation_id = m_next_adopter_designation_id++;
    m_pending_adopter_designations.set(designation_id, promise);

    async_designate_request_adopter(designation_id, transfer_lease.source_client_id, transfer_lease.source_request_id, adopter_client_id);

    return promise;
}

void RequestControlClient::request_adopter_designated(u64 designation_id)
{
    if (auto promise = m_pending_adopter_designations.take(designation_id); promise.has_value())
        (*promise)->resolve({});
}

NonnullRefPtr<Core::Promise<RequestControlClient::ResponseBodyPrefix>> RequestControlClient::read_response_body_prefix(RequestTransferLeaseKey transfer_lease, u32 byte_count)
{
    auto promise = Core::Promise<ResponseBodyPrefix>::construct();
    if (!is_open()) {
        promise->reject(Error::from_string_literal("RequestServer process died"));
        return promise;
    }

    auto read_id = m_next_response_body_prefix_read_id++;
    m_pending_response_body_prefix_reads.set(read_id, promise);

    async_read_response_body_prefix(read_id, transfer_lease.source_client_id, transfer_lease.source_request_id, byte_count);

    return promise;
}

void RequestControlClient::response_body_prefix_read(u64 read_id, Optional<ByteBuffer> prefix, Optional<RequestTimingInfo> timing_info)
{
    if (auto promise = m_pending_response_body_prefix_reads.take(read_id); promise.has_value())
        (*promise)->resolve({ move(prefix), timing_info });
}

NonnullRefPtr<Core::Promise<ByteString>> RequestControlClient::detect_dns_server(ByteString host, u16 port)
{
    auto promise = Core::Promise<ByteString>::construct();
    if (!is_open()) {
        promise->reject(Error::from_string_literal("RequestServer process died"));
        return promise;
    }

    auto detection_id = m_next_dns_server_detection_id++;
    m_pending_dns_server_detections.set(detection_id, promise);

    async_detect_dns_server(detection_id, move(host), port);

    return promise;
}

void RequestControlClient::detected_dns_server(u64 detection_id, ByteString server)
{
    if (auto promise = m_pending_dns_server_detections.take(detection_id); promise.has_value())
        (*promise)->resolve(move(server));
}

}
