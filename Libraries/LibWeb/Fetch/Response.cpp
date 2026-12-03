/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/Fetch/Body.h>
#include <LibWeb/Fetch/BodyInit.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Response.h>
#include <LibWeb/Infra/JSON.h>
#include <LibWeb/WebIDL/ExceptionOrUtils.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/Statuses.h>

// The responses that the Response objects in Bindings/Rust/src/fetch/response.rs hold, which are C++ objects.

namespace Web::Fetch {

using Infrastructure::ResponseView;

extern "C" {
// Defined in Bindings/Rust/src/fetch/response.rs.
Response* web_rust_fetch_response_create(JSVM*, ResponseView*, u8 guard);
ResponseView* web_rust_fetch_response_response(Response const*);

// Declared in Bindings/Rust/src/fetch/infrastructure/http/response_view.rs.
ResponseView* web_fetch_response_create_for_init(u16 status, ReadonlyBytes status_message, HTTP::HeaderList*, Infrastructure::Body*);
ResponseView* web_fetch_response_create_error();
ResponseView* web_fetch_response_create_redirect(u16 status, ReadonlyBytes location);
HTTP::HeaderList* web_fetch_response_header_list(ResponseView*);
u8 web_fetch_response_type(ResponseView*);
bool web_fetch_response_redirected(ResponseView*);
Infrastructure::Body* web_fetch_response_body(ResponseView*);
ResponseView* web_fetch_response_clone(void* realm, ResponseView*);
JSCompletion web_fetch_extract_json_body(void* realm, JSValue data, Infrastructure::Body** out_body);
}

GC::Ref<Response> Response::create(GC::Ref<ResponseView> response, Headers::Guard guard)
{
    return *web_rust_fetch_response_create(JS::HostABI::vm_to_abi(JS::VM::the()), response.ptr(), to_underlying(guard));
}

GC::Ref<ResponseView> Response::response() const
{
    return *web_rust_fetch_response_response(this);
}

bool Response::ok() const
{
    // The ok getter steps are to return true if this’s response’s status is an ok status; otherwise false.
    return Infrastructure::is_ok_status(response()->status());
}

void Response::array_buffer(GC::Ref<WebIDL::Promise> promise) const
{
    auto response = this->response();
    consume_body(promise, response->body(), ConsumeBodyType::ArrayBuffer, nullptr, response);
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

ResponseView* web_fetch_response_clone(void* realm, ResponseView* response)
{
    return response->clone(*static_cast<JS::Realm*>(realm)).ptr();
}

// Steps 1 and 2 of the static json(data, init) method steps.
JSCompletion web_fetch_extract_json_body(void* realm, JSValue data, Infrastructure::Body** out_body)
{
    auto& js_realm = *static_cast<JS::Realm*>(realm);
    auto result = [&]() -> WebIDL::ExceptionOr<GC::Ref<Infrastructure::Body>> {
        // 1. Let bytes the result of running serialize a JavaScript value to JSON bytes on data.
        auto bytes = TRY(Infra::serialize_javascript_value_to_json_bytes(js_realm, JS::HostABI::value_from_abi(data)));

        // 2. Let body be the result of extracting bytes.
        auto [body, _] = TRY(extract_body(js_realm, { bytes.bytes() }));
        return body;
    }();
    if (result.is_error())
        return JS::HostABI::throw_completion_to_abi(WebIDL::exception_to_throw_completion(js_realm.vm(), js_realm, result.release_error()).value());
    *out_body = result.value().ptr();
    return JS::HostABI::normal_completion_to_abi(JS::HostABI::value_to_abi(JS::js_undefined()));
}

}
