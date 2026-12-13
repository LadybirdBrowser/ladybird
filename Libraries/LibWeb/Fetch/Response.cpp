/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Response.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/Statuses.h>

// The responses that the Response objects in Bindings/Rust/src/fetch/response.rs hold, which are C++ objects.

namespace Web::Fetch {

using Infrastructure::ResponseView;

extern "C" {
// Defined in Bindings/Rust/src/fetch/response.rs.
Response* web_rust_fetch_response_create(ResponseView*, u8 guard);
ResponseView* web_rust_fetch_response_response(Response const*);

// Declared in Bindings/Rust/src/fetch/infrastructure/http/response_view.rs.
ResponseView* web_fetch_response_create_for_init(u16 status, ReadonlyBytes status_message, HTTP::HeaderList*, Infrastructure::Body*);
ResponseView* web_fetch_response_create_error();
ResponseView* web_fetch_response_create_redirect(u16 status, ReadonlyBytes location);
HTTP::HeaderList* web_fetch_response_header_list(ResponseView*);
u8 web_fetch_response_type(ResponseView*);
bool web_fetch_response_redirected(ResponseView*);
Infrastructure::Body* web_fetch_response_body(ResponseView*);
Infrastructure::Body* web_fetch_response_unsafe_body(ResponseView*);
bool web_fetch_response_body_length(ResponseView*, u64* out_length);
bool web_fetch_response_body_source(ResponseView*, void* bytes, void (*on_bytes)(void* bytes, ReadonlyBytes));
ResponseView* web_fetch_response_clone(HTML::EnvironmentSettingsObject*, ResponseView*);

// Declared in Bindings/Rust/src/fetch/infrastructure/http/responses.rs.
Infrastructure::Response* web_fetch_response_record_clone(ResponseView const*);
Infrastructure::Response* web_fetch_response_record_create_network_error(FlatPtr message);
void web_fetch_response_record_set_unsafe_body(Infrastructure::Response*, Core::ImmutableBytes const*);
void web_fetch_immutable_bytes(Core::ImmutableBytes const&, ReadonlyBytes& out_bytes);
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

// Steps 3 to 6 of initialize a response, on a new response whose header list the Headers object of the Response
// object already holds.
ResponseView* web_fetch_response_create_for_init(u16 status, ReadonlyBytes status_message, HTTP::HeaderList* header_list, Infrastructure::Body* body)
{
    auto response = Infrastructure::Response::create();
    response->set_header_list(NonnullRefPtr { *header_list });

    // 3. Set response’s response’s status to init["status"].
    response->set_status(status);

    // 4. Set response’s response’s status message to init["statusText"].
    response->set_status_message(ByteString { status_message });

    // 6. If body was given, then:
    //     2. Set response’s body to body’s body.
    if (body)
        response->set_body(Infrastructure::ResponseBody::from_fetch_body(body->fetch_body()));

    return ResponseView::create(response, body).ptr();
}

ResponseView* web_fetch_response_create_error()
{
    return ResponseView::network_error("Response created via `Response.error()`"_string).ptr();
}

// Steps 5 to 7 of the static redirect(url, status) method steps, on a new response.
ResponseView* web_fetch_response_create_redirect(u16 status, ReadonlyBytes location)
{
    auto response = Infrastructure::Response::create();

    // 5. Set responseObject’s response’s status to status.
    response->set_status(status);

    // 7. Append (`Location`, value) to responseObject’s response’s header list.
    response->header_list()->append({ "Location"sv, ByteString { location } });

    return ResponseView::create(response, nullptr).ptr();
}

HTTP::HeaderList* web_fetch_response_header_list(ResponseView* response)
{
    return &NonnullRefPtr { *response->header_list() }.leak_ref();
}

u8 web_fetch_response_type(ResponseView* response)
{
    return to_underlying(response->type());
}

bool web_fetch_response_redirected(ResponseView* response)
{
    // The redirected getter steps are to return true if this’s response’s URL list has more than one item; otherwise false.
    return response->url_list().size() > 1;
}

Infrastructure::Body* web_fetch_response_body(ResponseView* response)
{
    return response->body().ptr();
}

Infrastructure::Body* web_fetch_response_unsafe_body(ResponseView* response)
{
    return response->unsafe_response()->body().ptr();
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

ResponseView* web_fetch_response_clone(HTML::EnvironmentSettingsObject* settings_object, ResponseView* response)
{
    return response->clone(*settings_object).ptr();
}

Infrastructure::Response* web_fetch_response_record_clone(ResponseView const* response)
{
    return &response->record()->clone().leak_ref();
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
