/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Fetching/Checks.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibFetch/ServiceWorker/FetchEventTypes.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Response.h>
#include <LibWeb/Fetch/RustFFI.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWebCommon/HTML/PolicyContainers.h>

// The responses of Bindings/Rust/src/fetch/response.rs are records of libfetch_rust. These build the responses of the
// C++ fetch engine from them, and read them back from those responses.

namespace Web::Fetch {

using Infrastructure::ResponseView;

extern "C" {
// Defined in Bindings/Rust/src/fetch/response.rs.
Response* web_rust_fetch_response_create(ResponseView*, u8 guard);
ResponseView* web_rust_fetch_response_response(Response const*);

// Declared in Bindings/Rust/src/fetch/infrastructure/http/response_view.rs.
ResponseView* web_fetch_response_materialize(FFI::FfiResponse const*, Infrastructure::Body*);
void web_fetch_response_describe(ResponseView*, void* response, void (*on_response)(void*, FFI::FfiResponse const*, Infrastructure::Body*));
Infrastructure::Body* web_fetch_response_body(ResponseView*);
bool web_fetch_response_body_length(ResponseView*, u64* out_length);
bool web_fetch_response_is_blocked_by_cross_origin_resource_policy(ResponseView const*, HTML::EnvironmentSettingsObject const*);
bool web_fetch_response_body_source(ResponseView*, void* bytes, void (*on_bytes)(void* bytes, ReadonlyBytes));

// Declared in Bindings/Rust/src/fetch/infrastructure/http/responses.rs.
Infrastructure::Response* web_fetch_response_record_clone(ResponseView const*);
Infrastructure::Response* web_fetch_response_record_clone_record(Infrastructure::Response const*);
Infrastructure::Response* web_fetch_response_record_create_network_error(FlatPtr message);
void web_fetch_response_record_set_unsafe_body(Infrastructure::Response*, Core::ImmutableBytes const*);
void web_fetch_immutable_bytes(Core::ImmutableBytes const&, ReadonlyBytes& out_bytes);
Core::ImmutableBytes* web_fetch_immutable_bytes_create(Core::ImmutableBytes const&);
void web_fetch_immutable_bytes_destroy(Core::ImmutableBytes*);
bool web_fetch_response_record_is_network_error(Infrastructure::Response const*);
void web_fetch_response_record_ref(Infrastructure::Response const*);
void web_fetch_response_record_unref(Infrastructure::Response const*);
}

GC::Ref<Response> Response::create(GC::Ref<ResponseView> response, Headers::Guard guard)
{
    return *web_rust_fetch_response_create(response.ptr(), to_underlying(guard));
}

GC::Ref<ResponseView> Response::response() const
{
    return *web_rust_fetch_response_response(this);
}

using FFI::FfiResponse;
using InfrastructureResponse = Infrastructure::Response;

static_assert(to_underlying(InfrastructureResponse::Type::Basic) == to_underlying(FFI::ResponseType::Basic));
static_assert(to_underlying(InfrastructureResponse::Type::Error) == to_underlying(FFI::ResponseType::Error));
static_assert(to_underlying(InfrastructureResponse::Type::OpaqueRedirect) == to_underlying(FFI::ResponseType::OpaqueRedirect));
static_assert(to_underlying(InfrastructureResponse::CacheState::Validated) == to_underlying(FFI::CacheState::Validated));
static_assert(to_underlying(Infrastructure::RedirectTaint::CrossSite) == to_underlying(FFI::RedirectTaint::CrossSite));

// A response of the C++ fetch engine with the fields of the response of Rust, and the body of its unsafe response.
static NonnullRefPtr<InfrastructureResponse> materialize(FfiResponse const& from, Infrastructure::Body* body)
{
    // NB: The engine's filtered responses compute their view of the internal response, as when the engine made them.
    if (from.internal_response)
        return ServiceWorker::response_of_type(static_cast<InfrastructureResponse::Type>(from.type), materialize(*from.internal_response, body));

    auto response = from.has_network_error_message
        ? InfrastructureResponse::network_error(MUST(String::from_utf8(StringView { from.network_error_message })))
        : InfrastructureResponse::create();

    Vector<URL::URL> url_list;
    url_list.ensure_capacity(from.url_list.size());
    for (auto const& rust_url : from.url_list) {
        URL::URL url;
        url.set_from_rust(rust_url);
        url_list.unchecked_append(move(url));
    }
    Vector<HTTP::Header> headers;
    headers.ensure_capacity(from.header_list.size());
    for (auto const& header : from.header_list)
        headers.unchecked_append({ ByteString { header.name }, ByteString { header.value } });
    Vector<ByteString> cors_exposed_header_name_list;
    cors_exposed_header_name_list.ensure_capacity(from.cors_exposed_header_name_list.size());
    for (auto const& name : from.cors_exposed_header_name_list)
        cors_exposed_header_name_list.unchecked_append(ByteString { name });

    response->set_type(static_cast<InfrastructureResponse::Type>(from.type));
    response->set_aborted(from.aborted);
    response->set_url_list(move(url_list));
    response->set_status(from.status);
    response->set_status_message(ByteString { from.status_message });
    response->set_header_list(HTTP::HeaderList::create(move(headers)));
    if (from.has_body)
        response->set_body(Infrastructure::ResponseBody::from_fetch_body(body->fetch_body()));
    if (from.has_cache_state)
        response->set_cache_state(static_cast<InfrastructureResponse::CacheState>(from.cache_state));
    response->set_cors_exposed_header_name_list(move(cors_exposed_header_name_list));
    response->set_range_requested(from.range_requested);
    response->set_request_includes_credentials(from.request_includes_credentials);
    response->set_timing_allow_passed(from.timing_allow_passed);
    response->set_redirect_taint(static_cast<Infrastructure::RedirectTaint>(from.redirect_taint));
    if (from.has_padding)
        response->set_padding(from.padding);
    response->set_url_list_is_from_request(from.url_list_is_from_request);

    // NB: The other fields of a response of the C++ engine have no counterpart in the response of Rust: the body info,
    //     the navigation timing allow values list, the method, the response time and the network transport. Only the
    //     engine reads them, from its own responses.
    return response;
}

ResponseView* web_fetch_response_materialize(FfiResponse const* response, Infrastructure::Body* body)
{
    return ResponseView::create(materialize(*response, body), body).ptr();
}

// Lends the fields of a response of the C++ fetch engine to on_response, with those of its internal response.
template<typename Callback>
static void lend(InfrastructureResponse const& from, FfiResponse const* internal_response, Callback on_response)
{
    Vector<URL::FFI::RustUrl> url_list;
    url_list.ensure_capacity(from.url_list().size());
    for (auto const& url : from.url_list())
        url_list.unchecked_append(url.to_rust());
    Vector<FFI::FfiHeader> headers;
    headers.ensure_capacity(from.header_list()->headers().size());
    for (auto const& header : *from.header_list())
        headers.unchecked_append({ header.name.bytes(), header.value.bytes() });
    Vector<ReadonlyBytes> cors_exposed_header_name_list;
    cors_exposed_header_name_list.ensure_capacity(from.cors_exposed_header_name_list().size());
    for (auto const& name : from.cors_exposed_header_name_list())
        cors_exposed_header_name_list.unchecked_append(name.bytes());
    auto const& network_error_message = from.network_error_message();

    // NB: The fields that only the engine reads stay with it: see materialize().
    FfiResponse ffi_response {
        .type = static_cast<FFI::ResponseType>(from.type()),
        .aborted = from.aborted(),
        .url_list = url_list.span(),
        .status = from.status(),
        .status_message = from.status_message().bytes(),
        .header_list = headers.span(),
        .has_body = from.body().has_value(),
        .has_cache_state = from.cache_state().has_value(),
        .cache_state = static_cast<FFI::CacheState>(from.cache_state().value_or({})),
        .cors_exposed_header_name_list = cors_exposed_header_name_list.span(),
        .range_requested = from.range_requested(),
        .request_includes_credentials = from.request_includes_credentials(),
        .timing_allow_passed = from.timing_allow_passed(),
        .redirect_taint = static_cast<FFI::RedirectTaint>(from.redirect_taint()),
        .has_padding = from.padding().has_value(),
        .padding = from.padding().value_or(0),
        .url_list_is_from_request = from.url_list_is_from_request(),
        .has_network_error_message = network_error_message.has_value(),
        .network_error_message = network_error_message.has_value() ? network_error_message->bytes() : ReadonlyBytes {},
        .internal_response = internal_response,
    };
    on_response(ffi_response);
}

// Lends the fields of a response of the C++ fetch engine to on_response, for a response of Rust, with the body of its
// unsafe response.
void web_fetch_response_describe(ResponseView* response, void* context, void (*on_response)(void*, FfiResponse const*, Infrastructure::Body*))
{
    auto const& record = *response->record();
    auto describe = [&](FfiResponse const* internal_response) {
        lend(record, internal_response, [&](FfiResponse const& ffi_response) {
            on_response(context, &ffi_response, response->unsafe_body().ptr());
        });
    };
    if (auto const* filtered_response = as_if<Infrastructure::FilteredResponse>(record))
        lend(*filtered_response->internal_response(), nullptr, [&](FfiResponse const& internal_response) { describe(&internal_response); });
    else
        describe(nullptr);
}

Infrastructure::Body* web_fetch_response_body(ResponseView* response)
{
    return response->body().ptr();
}

bool web_fetch_response_body_length(ResponseView* response, u64* out_length)
{
    auto length = response->body_length();
    if (!length.has_value())
        return false;
    *out_length = *length;
    return true;
}

bool web_fetch_response_body_source(ResponseView* response, void* bytes, void (*on_bytes)(void* bytes, ReadonlyBytes))
{
    auto source = response->body_source();
    if (!source.has_value())
        return false;
    on_bytes(bytes, source->bytes());
    return true;
}

// https://fetch.spec.whatwg.org/#cross-origin-resource-policy-check
bool web_fetch_response_is_blocked_by_cross_origin_resource_policy(ResponseView const* response, HTML::EnvironmentSettingsObject const* settings_object)
{
    return Fetching::cross_origin_resource_policy_check(settings_object->origin(), settings_object->policy_container()->embedder_policy, *response->record()) == Infrastructure::RequestOrResponseBlocking::Blocked;
}

Infrastructure::Response* web_fetch_response_record_clone(ResponseView const* response)
{
    return &response->record()->clone().leak_ref();
}

Infrastructure::Response* web_fetch_response_record_clone_record(Infrastructure::Response const* response)
{
    return &response->clone().leak_ref();
}

Infrastructure::Response* web_fetch_response_record_create_network_error(FlatPtr message)
{
    return &Infrastructure::Response::network_error(Utf16String::from_raw(message).to_utf8()).leak_ref();
}

void web_fetch_response_record_set_unsafe_body(Infrastructure::Response* response, Core::ImmutableBytes const* bytes)
{
    response->unsafe_response()->set_body(Infrastructure::ResponseBody::from_bytes(*bytes));
}

void web_fetch_immutable_bytes(Core::ImmutableBytes const& immutable_bytes, ReadonlyBytes& out_bytes)
{
    out_bytes = immutable_bytes.bytes();
}

Core::ImmutableBytes* web_fetch_immutable_bytes_create(Core::ImmutableBytes const& immutable_bytes)
{
    return new Core::ImmutableBytes(immutable_bytes);
}

void web_fetch_immutable_bytes_destroy(Core::ImmutableBytes* immutable_bytes)
{
    delete immutable_bytes;
}

bool web_fetch_response_record_is_network_error(Infrastructure::Response const* response)
{
    return response->is_network_error();
}

void web_fetch_response_record_ref(Infrastructure::Response const* response)
{
    response->ref();
}

void web_fetch_response_record_unref(Infrastructure::Response const* response)
{
    response->unref();
}

}
