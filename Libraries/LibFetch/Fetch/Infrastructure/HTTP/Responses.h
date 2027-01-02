/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/Forward.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/Time.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <AK/Weakable.h>
#include <LibCore/ImmutableBytes.h>
#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Engine/FetchBodyDeliveryGate.h>
#include <LibFetch/Fetch/Engine/NetworkTransportHandle.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/FetchBody.h>
#include <LibGC/HoldsNoCellEdges.h>
#include <LibHTTP/HeaderList.h>
#include <LibRequests/NetworkError.h>
#include <LibURL/URL.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/ResponseCacheState.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/Statuses.h>
#include <LibWebCommon/Fetch/Infrastructure/RedirectTaint.h>

namespace Web::Fetch::Infrastructure {

class FetchParams;

// https://fetch.spec.whatwg.org/#concept-response
class FETCH_API Response
    : public RefCounted<Response>
    , public Weakable<Response> {
public:
    GC_HOLDS_NO_CELL_EDGES;

    using CacheState = ResponseCacheState;

    enum class Type {
        Basic,
        CORS,
        Default,
        Error,
        Opaque,
        OpaqueRedirect,
    };

    // https://fetch.spec.whatwg.org/#response-body-info
    struct BodyInfo {
        // https://fetch.spec.whatwg.org/#fetch-timing-info-encoded-body-size
        u64 encoded_size { 0 };

        // https://fetch.spec.whatwg.org/#fetch-timing-info-decoded-body-size
        u64 decoded_size { 0 };

        // https://fetch.spec.whatwg.org/#response-body-info-content-type
        Utf16String content_type {};

        bool operator==(BodyInfo const&) const = default;
    };

    // RequestServer bookkeeping is transport state, not JS-visible response data.
    struct NetworkTransport {
        NonnullRefPtr<Engine::NetworkTransportHandle> handle;
        NonnullRefPtr<Engine::FetchBodyDeliveryGate> body_delivery_gate;
        NonnullRefPtr<Engine::FetchByteChannel> body_channel;
    };

    [[nodiscard]] static NonnullRefPtr<Response> create();
    [[nodiscard]] static NonnullRefPtr<Response> aborted_network_error();
    [[nodiscard]] static NonnullRefPtr<Response> network_error(String message);
    [[nodiscard]] static NonnullRefPtr<Response> blocked_network_error(Requests::NetworkError reason);
    [[nodiscard]] static NonnullRefPtr<Response> appropriate_network_error(FetchParams const&);

    virtual ~Response() = default;

    [[nodiscard]] virtual Type type() const { return m_type; }
    void set_type(Type type) { m_type = type; }

    [[nodiscard]] virtual bool aborted() const { return m_aborted; }
    virtual void set_aborted(bool aborted) { m_aborted = aborted; }

    [[nodiscard]] virtual Vector<URL::URL> const& url_list() const { return m_url_list; }
    [[nodiscard]] virtual Vector<URL::URL>& url_list() { return m_url_list; }
    virtual void set_url_list(Vector<URL::URL> url_list) { m_url_list = move(url_list); }

    [[nodiscard]] virtual Status status() const { return m_status; }
    virtual void set_status(Status status) { m_status = status; }

    [[nodiscard]] virtual ByteString const& status_message() const { return m_status_message; }
    virtual void set_status_message(ByteString status_message) { m_status_message = move(status_message); }

    virtual NonnullRefPtr<HTTP::HeaderList> const& header_list() const { return m_header_list; }
    virtual void set_header_list(NonnullRefPtr<HTTP::HeaderList> header_list) { m_header_list = move(header_list); }

    [[nodiscard]] virtual Optional<ResponseBody const&> body() const { return m_body; }
    virtual void set_body(Optional<ResponseBody> body) { m_body = move(body); }

    [[nodiscard]] virtual Optional<CacheState> const& cache_state() const { return m_cache_state; }
    virtual void set_cache_state(Optional<CacheState> cache_state) { m_cache_state = move(cache_state); }

    [[nodiscard]] virtual Vector<ByteString> const& cors_exposed_header_name_list() const { return m_cors_exposed_header_name_list; }
    virtual void set_cors_exposed_header_name_list(Vector<ByteString> cors_exposed_header_name_list) { m_cors_exposed_header_name_list = move(cors_exposed_header_name_list); }

    [[nodiscard]] virtual bool range_requested() const { return m_range_requested; }
    virtual void set_range_requested(bool range_requested) { m_range_requested = range_requested; }

    [[nodiscard]] virtual bool request_includes_credentials() const { return m_request_includes_credentials; }
    virtual void set_request_includes_credentials(bool request_includes_credentials) { m_request_includes_credentials = request_includes_credentials; }

    [[nodiscard]] virtual bool timing_allow_passed() const { return m_timing_allow_passed; }
    virtual void set_timing_allow_passed(bool timing_allow_passed) { m_timing_allow_passed = timing_allow_passed; }

    [[nodiscard]] virtual Vector<Vector<String>> const& navigation_timing_allow_values_list() const { return m_navigation_timing_allow_values_list; }
    virtual void set_navigation_timing_allow_values_list(Vector<Vector<String>> navigation_timing_allow_values_list) { m_navigation_timing_allow_values_list = move(navigation_timing_allow_values_list); }

    [[nodiscard]] virtual BodyInfo const& body_info() const { return m_body_info; }
    virtual void set_body_info(BodyInfo body_info) { m_body_info = move(body_info); }
    void set_body_sizes(u64 encoded_size, u64 decoded_size);

    [[nodiscard]] virtual RedirectTaint redirect_taint() const { return m_redirect_taint; }
    virtual void set_redirect_taint(RedirectTaint redirect_taint) { m_redirect_taint = redirect_taint; }

    [[nodiscard]] static u32 draw_padding();
    [[nodiscard]] virtual Optional<u32> padding() const { return m_padding; }
    virtual void set_padding(Optional<u32> padding) { m_padding = padding; }

    [[nodiscard]] virtual bool url_list_is_from_request() const { return m_url_list_is_from_request; }
    virtual void set_url_list_is_from_request(bool url_list_is_from_request) { m_url_list_is_from_request = url_list_is_from_request; }

    [[nodiscard]] bool is_aborted_network_error() const;
    [[nodiscard]] bool is_network_error() const;

    [[nodiscard]] Optional<URL::URL const&> url() const;
    [[nodiscard]] ErrorOr<Optional<URL::URL>> location_url(Optional<StringView> request_fragment) const;

    [[nodiscard]] NonnullRefPtr<Response> clone() const;

    [[nodiscard]] NonnullRefPtr<Response const> unsafe_response() const;
    [[nodiscard]] NonnullRefPtr<Response> unsafe_response();

    [[nodiscard]] bool is_cors_same_origin() const;
    [[nodiscard]] bool is_cors_cross_origin() const;

    // Non-standard
    [[nodiscard]] Optional<String> const& network_error_message() const { return m_network_error_message; }

    // Why the request was blocked before it reached the network. DevTools shows this, and the page does not see it.
    [[nodiscard]] Optional<Requests::NetworkError> blocked_reason() const { return m_blocked_reason; }
    MonotonicTime monotonic_response_time() const { return m_monotonic_response_time; }
    [[nodiscard]] virtual Optional<NetworkTransport> const& network_transport() const { return m_network_transport; }
    [[nodiscard]] bool redirected_by_extension() const;
    virtual void set_network_transport(NetworkTransport network_transport) { m_network_transport = move(network_transport); }
    virtual void release_request_transfer_lease() const;
    // Releases the request's transfer lease, and posts the release of the body's navigation hold to the transport's executor.
    virtual void resume_body_delivery() const;

protected:
    explicit Response(NonnullRefPtr<HTTP::HeaderList>);

private:
    // https://fetch.spec.whatwg.org/#concept-response-type
    // A response has an associated type which is "basic", "cors", "default", "error", "opaque", or "opaqueredirect". Unless stated otherwise, it is "default".
    Type m_type { Type::Default };

    // https://fetch.spec.whatwg.org/#concept-response-aborted
    // A response can have an associated aborted flag, which is initially unset.
    bool m_aborted { false };

    // https://fetch.spec.whatwg.org/#concept-response-url-list
    // A response has an associated URL list (a list of zero or more URLs). Unless stated otherwise, it is the empty list.
    Vector<URL::URL> m_url_list;

    // https://fetch.spec.whatwg.org/#concept-response-status
    // A response has an associated status, which is a status. Unless stated otherwise it is 200.
    Status m_status { 200 };

    // https://fetch.spec.whatwg.org/#concept-response-status-message
    // A response has an associated status message. Unless stated otherwise it is the empty byte sequence.
    ByteString m_status_message;

    // https://fetch.spec.whatwg.org/#concept-response-header-list
    // A response has an associated header list (a header list). Unless stated otherwise it is empty.
    NonnullRefPtr<HTTP::HeaderList> m_header_list;

    // https://fetch.spec.whatwg.org/#concept-response-body
    // A response has an associated body (null or a body). Unless stated otherwise it is null.
    Optional<ResponseBody> m_body;

    // https://fetch.spec.whatwg.org/#concept-response-cache-state
    // A response has an associated cache state (the empty string, "local", or "validated"). Unless stated otherwise, it is the empty string.
    Optional<CacheState> m_cache_state;

    // https://fetch.spec.whatwg.org/#concept-response-cors-exposed-header-name-list
    // A response has an associated CORS-exposed header-name list (a list of zero or more header names). The list is empty unless otherwise specified.
    Vector<ByteString> m_cors_exposed_header_name_list;

    // https://fetch.spec.whatwg.org/#concept-response-range-requested-flag
    // A response has an associated range-requested flag, which is initially unset.
    bool m_range_requested { false };

    // https://fetch.spec.whatwg.org/#response-request-includes-credentials
    // A response has an associated request-includes-credentials (a boolean), which is initially true.
    bool m_request_includes_credentials { true };

    // https://fetch.spec.whatwg.org/#concept-response-timing-allow-passed
    // A response has an associated timing allow passed flag, which is initially unset.
    bool m_timing_allow_passed { false };

    // https://fetch.spec.whatwg.org/#response-navigation-timing-allow-values-list
    // A response has an associated navigation timing allow values list (a list of lists of strings). Unless stated otherwise, it is « ».
    Vector<Vector<String>> m_navigation_timing_allow_values_list;

    // https://fetch.spec.whatwg.org/#concept-response-body-info
    // A response has an associated body info (a response body info). Unless stated otherwise, it is a new response body info.
    BodyInfo m_body_info;

    // https://fetch.spec.whatwg.org/#response-service-worker-timing-info
    // FIXME: A response has an associated service worker timing info (null or a service worker timing info), which is initially null.

    // https://fetch.spec.whatwg.org/#response-redirect-taint
    // A response has an associated redirect taint ("same-origin", "same-site", or "cross-site"), which is initially "same-origin".
    RedirectTaint m_redirect_taint { RedirectTaint::SameOrigin };

    // Non-standard
    ByteString m_method;
    MonotonicTime m_monotonic_response_time;

    // AD-HOC: What a cache charges for the response beyond its size, so that the storage usage of a site does not tell
    //         the site the size of a resource of another origin. An opaque or opaque-redirect filtered response has
    //         one, which is drawn once and goes with the response and its clones, as in other engines.
    Optional<u32> m_padding;

    // AD-HOC: Whether main fetch set the URL list to that of the request, because the response had no URL of its own.
    bool m_url_list_is_from_request { false };

    Optional<String> m_network_error_message;
    Optional<Requests::NetworkError> m_blocked_reason;
    Optional<NetworkTransport> m_network_transport;

public:
    [[nodiscard]] ByteString const& method() const { return m_method; }
    void set_method(ByteString method) { m_method = move(method); }
};

// https://fetch.spec.whatwg.org/#concept-filtered-response
class FETCH_API FilteredResponse : public Response {
public:
    FilteredResponse(NonnullRefPtr<Response>, NonnullRefPtr<HTTP::HeaderList>);
    virtual ~FilteredResponse() = 0;

    [[nodiscard]] virtual Type type() const override { return m_internal_response->type(); }

    [[nodiscard]] virtual bool aborted() const override { return m_internal_response->aborted(); }
    virtual void set_aborted(bool aborted) override { m_internal_response->set_aborted(aborted); }

    [[nodiscard]] virtual Vector<URL::URL> const& url_list() const override { return m_internal_response->url_list(); }
    [[nodiscard]] virtual Vector<URL::URL>& url_list() override { return m_internal_response->url_list(); }
    virtual void set_url_list(Vector<URL::URL> url_list) override { m_internal_response->set_url_list(move(url_list)); }

    [[nodiscard]] virtual Status status() const override { return m_internal_response->status(); }
    virtual void set_status(Status status) override { m_internal_response->set_status(status); }

    [[nodiscard]] virtual ByteString const& status_message() const override { return m_internal_response->status_message(); }
    virtual void set_status_message(ByteString status_message) override { m_internal_response->set_status_message(move(status_message)); }

    virtual NonnullRefPtr<HTTP::HeaderList> const& header_list() const override { return m_internal_response->header_list(); }
    virtual void set_header_list(NonnullRefPtr<HTTP::HeaderList> header_list) override { m_internal_response->set_header_list(header_list); }

    [[nodiscard]] virtual Optional<ResponseBody const&> body() const override { return m_internal_response->body(); }
    virtual void set_body(Optional<ResponseBody> body) override { m_internal_response->set_body(move(body)); }

    [[nodiscard]] virtual Optional<CacheState> const& cache_state() const override { return m_internal_response->cache_state(); }
    virtual void set_cache_state(Optional<CacheState> cache_state) override { m_internal_response->set_cache_state(move(cache_state)); }

    [[nodiscard]] virtual Vector<ByteString> const& cors_exposed_header_name_list() const override { return m_internal_response->cors_exposed_header_name_list(); }
    virtual void set_cors_exposed_header_name_list(Vector<ByteString> cors_exposed_header_name_list) override { m_internal_response->set_cors_exposed_header_name_list(move(cors_exposed_header_name_list)); }

    [[nodiscard]] virtual bool range_requested() const override { return m_internal_response->range_requested(); }
    virtual void set_range_requested(bool range_requested) override { m_internal_response->set_range_requested(range_requested); }

    [[nodiscard]] virtual bool request_includes_credentials() const override { return m_internal_response->request_includes_credentials(); }
    virtual void set_request_includes_credentials(bool request_includes_credentials) override { m_internal_response->set_request_includes_credentials(request_includes_credentials); }

    [[nodiscard]] virtual bool timing_allow_passed() const override { return m_internal_response->timing_allow_passed(); }
    virtual void set_timing_allow_passed(bool timing_allow_passed) override { m_internal_response->set_timing_allow_passed(timing_allow_passed); }

    [[nodiscard]] virtual Vector<Vector<String>> const& navigation_timing_allow_values_list() const override { return m_internal_response->navigation_timing_allow_values_list(); }
    virtual void set_navigation_timing_allow_values_list(Vector<Vector<String>> navigation_timing_allow_values_list) override { m_internal_response->set_navigation_timing_allow_values_list(move(navigation_timing_allow_values_list)); }

    [[nodiscard]] virtual BodyInfo const& body_info() const override { return m_internal_response->body_info(); }
    virtual void set_body_info(BodyInfo body_info) override { m_internal_response->set_body_info(move(body_info)); }

    [[nodiscard]] virtual RedirectTaint redirect_taint() const override { return m_internal_response->redirect_taint(); }
    virtual void set_redirect_taint(RedirectTaint redirect_taint) override { m_internal_response->set_redirect_taint(redirect_taint); }
    [[nodiscard]] virtual Optional<u32> padding() const override { return m_internal_response->padding(); }
    virtual void set_padding(Optional<u32> padding) override { m_internal_response->set_padding(padding); }
    [[nodiscard]] virtual bool url_list_is_from_request() const override { return m_internal_response->url_list_is_from_request(); }
    virtual void set_url_list_is_from_request(bool url_list_is_from_request) override { m_internal_response->set_url_list_is_from_request(url_list_is_from_request); }
    [[nodiscard]] virtual Optional<NetworkTransport> const& network_transport() const override { return m_internal_response->network_transport(); }
    virtual void set_network_transport(NetworkTransport network_transport) override { m_internal_response->set_network_transport(move(network_transport)); }
    virtual void release_request_transfer_lease() const override { m_internal_response->release_request_transfer_lease(); }
    virtual void resume_body_delivery() const override { m_internal_response->resume_body_delivery(); }

    [[nodiscard]] NonnullRefPtr<Response const> internal_response() const { return m_internal_response; }
    [[nodiscard]] NonnullRefPtr<Response> internal_response() { return m_internal_response; }

private:
    // https://fetch.spec.whatwg.org/#concept-internal-response
    NonnullRefPtr<Response> m_internal_response;
};

// https://fetch.spec.whatwg.org/#concept-filtered-response-basic
class FETCH_API BasicFilteredResponse final : public FilteredResponse {
public:
    [[nodiscard]] static NonnullRefPtr<BasicFilteredResponse> create(NonnullRefPtr<Response>);

    [[nodiscard]] virtual Type type() const override { return Type::Basic; }
    virtual NonnullRefPtr<HTTP::HeaderList> const& header_list() const override { return m_header_list; }

private:
    BasicFilteredResponse(NonnullRefPtr<Response>, NonnullRefPtr<HTTP::HeaderList>);

    NonnullRefPtr<HTTP::HeaderList> m_header_list;
};

// https://fetch.spec.whatwg.org/#concept-filtered-response-cors
class FETCH_API CORSFilteredResponse final : public FilteredResponse {
public:
    [[nodiscard]] static NonnullRefPtr<CORSFilteredResponse> create(NonnullRefPtr<Response>);

    [[nodiscard]] virtual Type type() const override { return Type::CORS; }
    virtual NonnullRefPtr<HTTP::HeaderList> const& header_list() const override { return m_header_list; }

private:
    CORSFilteredResponse(NonnullRefPtr<Response>, NonnullRefPtr<HTTP::HeaderList>);

    NonnullRefPtr<HTTP::HeaderList> m_header_list;
};

// https://fetch.spec.whatwg.org/#concept-filtered-response-opaque
class FETCH_API OpaqueFilteredResponse final : public FilteredResponse {
public:
    [[nodiscard]] static NonnullRefPtr<OpaqueFilteredResponse> create(NonnullRefPtr<Response>);

    [[nodiscard]] virtual Type type() const override { return Type::Opaque; }
    [[nodiscard]] virtual Vector<URL::URL> const& url_list() const override { return m_url_list; }
    [[nodiscard]] virtual Vector<URL::URL>& url_list() override { return m_url_list; }
    [[nodiscard]] virtual Status status() const override { return 0; }
    [[nodiscard]] virtual ByteString const& status_message() const override { return m_method; }
    virtual NonnullRefPtr<HTTP::HeaderList> const& header_list() const override { return m_header_list; }
    [[nodiscard]] virtual Optional<ResponseBody const&> body() const override { return {}; }

private:
    OpaqueFilteredResponse(NonnullRefPtr<Response>, NonnullRefPtr<HTTP::HeaderList>);

    Vector<URL::URL> m_url_list;
    ByteString const m_method;
    NonnullRefPtr<HTTP::HeaderList> m_header_list;
};

// https://fetch.spec.whatwg.org/#concept-filtered-response-opaque-redirect
class FETCH_API OpaqueRedirectFilteredResponse final : public FilteredResponse {
public:
    [[nodiscard]] static NonnullRefPtr<OpaqueRedirectFilteredResponse> create(NonnullRefPtr<Response>);

    [[nodiscard]] virtual Type type() const override { return Type::OpaqueRedirect; }
    [[nodiscard]] virtual Status status() const override { return 0; }
    [[nodiscard]] virtual ByteString const& status_message() const override { return m_method; }
    virtual NonnullRefPtr<HTTP::HeaderList> const& header_list() const override { return m_header_list; }
    [[nodiscard]] virtual Optional<ResponseBody const&> body() const override { return {}; }

private:
    OpaqueRedirectFilteredResponse(NonnullRefPtr<Response>, NonnullRefPtr<HTTP::HeaderList>);

    ByteString const m_method;
    NonnullRefPtr<HTTP::HeaderList> m_header_list;
};

}
