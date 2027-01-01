/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/MemoryStream.h>
#include <AK/Queue.h>
#include <LibCore/ImmutableBytes.h>
#include <LibFetch/ServiceWorker/FetchEventTypes.h>
#include <LibHTTP/HeaderList.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibIPC/Message.h>

namespace Web::ServiceWorker {

FetchEventRequest describe_request(Fetch::Infrastructure::Request const& request)
{
    Optional<ByteBuffer> body;
    request.body().visit(
        [](Empty) { },
        [&](ByteBuffer const& bytes) { body = MUST(ByteBuffer::copy(bytes)); },
        [&](Fetch::Infrastructure::FetchBody const& fetch_body) {
            // FIXME: Send a body that has no source, whose bytes are only in its stream.
            if (auto const& source = fetch_body.source(); source.has_value())
                body = MUST(ByteBuffer::copy(source->bytes()));
            else
                body = ByteBuffer {};
        });

    // AD-HOC: The fetch event of a request that a redirect led to the service worker is for the URL the request was
    //         redirected to, which is the only URL of the event's request. The URLs before it are kept as the request's
    //         redirect chain, for the checks that read the URL list of a redirected request.
    auto redirect_chain = request.redirect_chain();
    for (size_t i = 0; i + 1 < request.url_list().size(); ++i)
        redirect_chain.append(request.url_list()[i]);

    return FetchEventRequest {
        .method = request.method(),
        .url_list = { request.current_url() },
        .redirect_chain = move(redirect_chain),
        .origin = request.origin().has<URL::Origin>() ? request.origin().get<URL::Origin>() : Optional<URL::Origin> {},
        .header_list = request.header_list()->headers(),
        .body = move(body),
        .destination = request.destination(),
        .mode = request.mode(),
        .credentials_mode = request.credentials_mode(),
        .cache_mode = request.cache_mode(),
        .redirect_mode = request.redirect_mode(),
        .referrer = request.referrer(),
        .referrer_policy = request.referrer_policy(),
        .integrity_metadata = request.integrity_metadata().to_utf8_but_should_be_ported_to_utf16(),
        .keepalive = request.keepalive(),
        .reload_navigation = request.reload_navigation(),
        .history_navigation = request.history_navigation(),
        .client_id = {},
        .resulting_client_id = {},
        .replaces_client_id = request.replaces_client_id().to_string(),
        .navigation_is_preloaded = false,
    };
}

NonnullRefPtr<Fetch::Infrastructure::Request> request_from(FetchEventRequest&& descriptor)
{
    auto request = Fetch::Infrastructure::Request::create();
    request->set_method(move(descriptor.method));
    request->set_url_list(move(descriptor.url_list));
    request->set_redirect_chain(move(descriptor.redirect_chain));
    if (descriptor.origin.has_value())
        request->set_origin(descriptor.origin.release_value());
    request->set_header_list(HTTP::HeaderList::create(move(descriptor.header_list)));
    if (descriptor.body.has_value())
        request->set_body(Fetch::Infrastructure::FetchBody::from_bytes(Core::ImmutableBytes::adopt(descriptor.body.release_value())));
    request->set_destination(descriptor.destination);
    request->set_mode(descriptor.mode);
    request->set_credentials_mode(descriptor.credentials_mode);
    request->set_cache_mode(descriptor.cache_mode);
    request->set_redirect_mode(descriptor.redirect_mode);
    request->set_referrer(move(descriptor.referrer));
    request->set_referrer_policy(descriptor.referrer_policy);
    request->set_integrity_metadata(Utf16String::from_utf8(descriptor.integrity_metadata));
    request->set_keepalive(descriptor.keepalive);
    request->set_reload_navigation(descriptor.reload_navigation);
    request->set_history_navigation(descriptor.history_navigation);
    return request;
}

FetchEventResponse describe_response(Fetch::Infrastructure::Response const& response)
{
    auto const* filtered_response = as_if<Fetch::Infrastructure::FilteredResponse>(response);
    auto const& internal_response = filtered_response ? *filtered_response->internal_response() : response;

    // An opaque response without a URL of its own must not turn into one of the URL that it was requested with.
    auto url_list = response.type() == Fetch::Infrastructure::Response::Type::Opaque && internal_response.url_list_is_from_request()
        ? Vector<URL::URL> {}
        : internal_response.url_list();

    return FetchEventResponse {
        .type = response.type(),
        .status = internal_response.status(),
        .status_message = internal_response.status_message(),
        .header_list = internal_response.header_list()->headers(),
        .url_list = move(url_list),
        .cors_exposed_header_name_list = internal_response.cors_exposed_header_name_list(),
        .range_requested = internal_response.range_requested(),
        .request_includes_credentials = internal_response.request_includes_credentials(),
        .timing_allow_passed = internal_response.timing_allow_passed(),
        .redirect_taint = internal_response.redirect_taint(),
        .padding = internal_response.padding(),
    };
}

NonnullRefPtr<Fetch::Infrastructure::Response> internal_response_from(FetchEventResponse const& descriptor)
{
    auto internal_response = Fetch::Infrastructure::Response::create();
    internal_response->set_status(descriptor.status);
    internal_response->set_status_message(descriptor.status_message);
    internal_response->set_header_list(HTTP::HeaderList::create(descriptor.header_list));
    internal_response->set_url_list(descriptor.url_list);
    internal_response->set_cors_exposed_header_name_list(descriptor.cors_exposed_header_name_list);
    internal_response->set_range_requested(descriptor.range_requested);
    internal_response->set_request_includes_credentials(descriptor.request_includes_credentials);
    internal_response->set_timing_allow_passed(descriptor.timing_allow_passed);
    internal_response->set_redirect_taint(descriptor.redirect_taint);
    internal_response->set_padding(descriptor.padding);
    return internal_response;
}

NonnullRefPtr<Fetch::Infrastructure::Response> response_of_type(Fetch::Infrastructure::Response::Type type, NonnullRefPtr<Fetch::Infrastructure::Response> internal_response)
{
    using Type = Fetch::Infrastructure::Response::Type;
    switch (type) {
    case Type::Basic:
        return Fetch::Infrastructure::BasicFilteredResponse::create(move(internal_response));
    case Type::CORS:
        return Fetch::Infrastructure::CORSFilteredResponse::create(move(internal_response));
    case Type::Opaque:
        return Fetch::Infrastructure::OpaqueFilteredResponse::create(move(internal_response));
    case Type::OpaqueRedirect:
        return Fetch::Infrastructure::OpaqueRedirectFilteredResponse::create(move(internal_response));
    case Type::Default:
        return internal_response;
    case Type::Error:
        break;
    }
    VERIFY_NOT_REACHED();
}

template<typename T>
static ErrorOr<ByteBuffer> encoded(T const& description)
{
    IPC::MessageBuffer message;
    IPC::Encoder encoder { message };
    TRY(encoder.encode(description));
    if (message.is_too_big_to_send())
        return Error::from_string_literal("The description is too big to encode");
    return ByteBuffer::copy(message.data().span());
}

template<typename T>
static ErrorOr<T> decoded(ReadonlyBytes bytes)
{
    Queue<IPC::Attachment> attachments;
    FixedMemoryStream stream { bytes };
    IPC::Decoder decoder { stream, attachments };
    return decoder.decode<T>();
}

ErrorOr<ByteBuffer> description_bytes(FetchEventRequest const& description)
{
    return encoded(description);
}

ErrorOr<ByteBuffer> description_bytes(FetchEventResponse const& description)
{
    return encoded(description);
}

ErrorOr<FetchEventRequest> request_description_from(ReadonlyBytes bytes)
{
    return decoded<FetchEventRequest>(bytes);
}

ErrorOr<FetchEventResponse> response_description_from(ReadonlyBytes bytes)
{
    return decoded<FetchEventResponse>(bytes);
}

}
