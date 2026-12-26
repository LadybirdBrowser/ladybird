/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibHTTP/Cache/CacheMode.h>
#include <LibHTTP/Header.h>
#include <LibIPC/TransportHandle.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/RequestReferrer.h>
#include <LibWebCommon/Fetch/Infrastructure/RedirectTaint.h>
#include <LibWebCommon/ReferrerPolicy/ReferrerPolicy.h>

namespace Web::ServiceWorker {

using FetchEventId = u64;

// https://w3c.github.io/ServiceWorker/#create-fetch-event-and-dispatch
struct FetchEventRequest {
    ByteString method;
    Vector<URL::URL> url_list;
    Vector<URL::URL> redirect_chain;
    Optional<URL::Origin> origin;
    Vector<HTTP::Header> header_list;
    Optional<ByteBuffer> body;
    Optional<Fetch::Infrastructure::Request::Destination> destination;
    Fetch::Infrastructure::Request::Mode mode { Fetch::Infrastructure::Request::Mode::NoCORS };
    Fetch::Infrastructure::Request::CredentialsMode credentials_mode { Fetch::Infrastructure::Request::CredentialsMode::SameOrigin };
    HTTP::CacheMode cache_mode { HTTP::CacheMode::Default };
    Fetch::Infrastructure::Request::RedirectMode redirect_mode { Fetch::Infrastructure::Request::RedirectMode::Follow };
    Fetch::Infrastructure::RequestReferrerType referrer;
    ReferrerPolicy::ReferrerPolicy referrer_policy { ReferrerPolicy::ReferrerPolicy::EmptyString };
    String integrity_metadata;
    bool keepalive { false };
    bool reload_navigation { false };
    bool history_navigation { false };

    // 17.4.8. If client is not null, initialize e's clientId attribute to client's id.
    // 17.4.9. If request is a non-subresource request, request's destination is not "report", and reservedClient is not
    //         null, initialize e's resultingClientId attribute to reservedClient's id.
    String client_id;
    String resulting_client_id;

    // 17.4.10. If request is a navigation request, initialize e's replacesClientId attribute to request's replaces
    //          client id.
    String replaces_client_id;

    // https://w3c.github.io/ServiceWorker/#on-fetch-request-algorithm
    // 15.1. If registration's navigation preload enabled flag is set then:
    bool navigation_is_preloaded { false };
};

// A response's type, and the fields of its internal response.
struct FetchEventResponse {
    Fetch::Infrastructure::Response::Type type { Fetch::Infrastructure::Response::Type::Default };
    u16 status { 200 };
    ByteString status_message;
    Vector<HTTP::Header> header_list;
    Vector<URL::URL> url_list;
    Vector<ByteString> cors_exposed_header_name_list;
    bool range_requested { false };
    bool request_includes_credentials { true };
    bool timing_allow_passed { false };
    Fetch::Infrastructure::RedirectTaint redirect_taint { Fetch::Infrastructure::RedirectTaint::SameOrigin };
    Optional<u32> padding;
};

// https://w3c.github.io/ServiceWorker/#create-fetch-event-and-dispatch
enum class FetchEventOutcome : u8 {
    Fallback,
    NetworkError,
    Response,
};

FETCH_API FetchEventRequest describe_request(Fetch::Infrastructure::Request const&);
FETCH_API NonnullRefPtr<Fetch::Infrastructure::Request> request_from(FetchEventRequest&&);
FETCH_API FetchEventResponse describe_response(Fetch::Infrastructure::Response const&);
FETCH_API NonnullRefPtr<Fetch::Infrastructure::Response> internal_response_from(FetchEventResponse const&);
FETCH_API NonnullRefPtr<Fetch::Infrastructure::Response> response_of_type(Fetch::Infrastructure::Response::Type, NonnullRefPtr<Fetch::Infrastructure::Response> internal_response);

// What a description crosses processes as.
FETCH_API ErrorOr<ByteBuffer> description_bytes(FetchEventRequest const&);
FETCH_API ErrorOr<ByteBuffer> description_bytes(FetchEventResponse const&);
FETCH_API ErrorOr<FetchEventRequest> request_description_from(ReadonlyBytes);
FETCH_API ErrorOr<FetchEventResponse> response_description_from(ReadonlyBytes);

}

#include <LibFetch/ServiceWorker/FetchEventTypesCodecs.h>
