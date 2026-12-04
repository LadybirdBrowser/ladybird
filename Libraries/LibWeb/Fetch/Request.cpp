/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/MIME.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Heap.h>
#include <LibHTTP/Method.h>
#include <LibJS/Runtime/Realm.h>
#include <LibWeb/DOM/AbortSignal.h>
#include <LibWeb/DOMURL/DOMURL.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Request.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Streams/ReadableStream.h>
#include <LibWeb/Streams/TransformStream.h>
#include <LibWeb/WebIDL/Promise.h>

// The requests that the Request objects in Bindings/Rust/src/fetch/request.rs hold, which are C++ objects. The
// enumerations cross as the index of their value in Fetch/Request.idl.

namespace Web::Fetch {

using InfrastructureRequest = Infrastructure::Request;

extern "C" {
// Defined in Bindings/Rust/src/fetch/request.rs.
InfrastructureRequest* web_rust_fetch_request_request(Request const*);
DOM::AbortSignal* web_rust_fetch_request_signal(Request const*);
Infrastructure::Body* web_rust_fetch_request_body(Request const*);

// Declared in Bindings/Rust/src/fetch/infrastructure/http/requests.rs.
InfrastructureRequest* web_fetch_request_create();
u8 web_fetch_request_create_with_parsed_url(void* realm, FlatPtr input, InfrastructureRequest** out_request);
void web_fetch_request_initialize_from(InfrastructureRequest*, InfrastructureRequest const* input, void* realm, bool no_traversable);
void web_fetch_request_reset_for_non_empty_init(InfrastructureRequest*);
bool web_fetch_request_set_referrer_from_init(InfrastructureRequest*, void* realm, FlatPtr referrer);
HTTP::HeaderList* web_fetch_request_header_list(InfrastructureRequest const*);
FlatPtr web_fetch_request_extract_mime_type(InfrastructureRequest const*);
bool web_fetch_request_has_body(InfrastructureRequest const*);
void web_fetch_request_set_body(InfrastructureRequest*, Infrastructure::Body*);
void web_fetch_request_method(InfrastructureRequest const*, void* bytes, void (*on_bytes)(void*, ReadonlyBytes));
void web_fetch_request_set_method(InfrastructureRequest*, ReadonlyBytes);
bool web_fetch_request_method_is_get_or_head(InfrastructureRequest const*);
bool web_fetch_request_method_is_cors_safelisted(InfrastructureRequest const*);
FlatPtr web_fetch_request_url(InfrastructureRequest const*);
u8 web_fetch_request_destination(InfrastructureRequest const*);
FlatPtr web_fetch_request_referrer(InfrastructureRequest const*);
u8 web_fetch_request_referrer_policy(InfrastructureRequest const*);
void web_fetch_request_set_referrer_policy(InfrastructureRequest*, u8);
u8 web_fetch_request_mode(InfrastructureRequest const*);
void web_fetch_request_set_mode(InfrastructureRequest*, u8);
u8 web_fetch_request_credentials_mode(InfrastructureRequest const*);
void web_fetch_request_set_credentials_mode(InfrastructureRequest*, u8);
u8 web_fetch_request_cache_mode(InfrastructureRequest const*);
void web_fetch_request_set_cache_mode(InfrastructureRequest*, u8);
u8 web_fetch_request_redirect_mode(InfrastructureRequest const*);
void web_fetch_request_set_redirect_mode(InfrastructureRequest*, u8);
FlatPtr web_fetch_request_integrity_metadata(InfrastructureRequest const*);
void web_fetch_request_set_integrity_metadata(InfrastructureRequest*, FlatPtr);
bool web_fetch_request_keepalive(InfrastructureRequest const*);
void web_fetch_request_set_keepalive(InfrastructureRequest*, bool);
bool web_fetch_request_reload_navigation(InfrastructureRequest const*);
bool web_fetch_request_history_navigation(InfrastructureRequest const*);
void web_fetch_request_set_priority(InfrastructureRequest*, u8);
void web_fetch_request_set_use_cors_preflight(InfrastructureRequest*);
InfrastructureRequest* web_fetch_request_clone(InfrastructureRequest const*);
bool web_fetch_body_has_source(Infrastructure::Body*);
Infrastructure::Body* web_fetch_body_create_proxy(void* realm, Infrastructure::Body*);
Infrastructure::Body* web_fetch_body_clone(void* realm, Infrastructure::Body*);
}

NonnullRefPtr<InfrastructureRequest> Request::request() const
{
    return *web_rust_fetch_request_request(this);
}

GC::Ref<DOM::AbortSignal> Request::signal() const
{
    return *web_rust_fetch_request_signal(this);
}

GC::Ptr<Infrastructure::Body> Request::body() const
{
    return web_rust_fetch_request_body(this);
}

static JS::Realm& realm_from_abi(void* realm)
{
    return *static_cast<JS::Realm*>(realm);
}

static Utf16String serialized(URL::URL const& url)
{
    auto serialized_url = url.serialize();
    return Utf16String::from_ascii_without_validation(serialized_url.bytes());
}

InfrastructureRequest* web_fetch_request_create()
{
    return &InfrastructureRequest::create().leak_ref();
}

// Steps 5.1 to 5.4 of the new Request(input, init) constructor steps, for a string input.
u8 web_fetch_request_create_with_parsed_url(void* realm, FlatPtr input, InfrastructureRequest** out_request)
{
    // 1. Let parsedURL be the result of parsing input with baseURL.
    auto base_url = HTML::principal_realm_settings_object(realm_from_abi(realm)).api_base_url();
    auto input_string = Utf16String::from_raw(input);
    auto parsed_url = DOMURL::parse(input_string.utf16_view(), base_url);

    // 2. If parsedURL is failure, then throw a TypeError.
    if (!parsed_url.has_value())
        return 1;

    // 3. If parsedURL includes credentials, then throw a TypeError.
    if (parsed_url->includes_credentials())
        return 2;

    // 4. Set request to a new request whose URL is parsedURL.
    auto request = InfrastructureRequest::create();
    request->set_url(parsed_url.release_value());
    *out_request = &request.leak_ref();
    return 0;
}

// Step 12 of the new Request(input, init) constructor steps, which sets the properties of this's request.
void web_fetch_request_initialize_from(InfrastructureRequest* request, InfrastructureRequest const* input_request, void* realm, bool no_traversable)
{
    auto& relevant_settings_object = HTML::principal_realm_settings_object(realm_from_abi(realm));

    // 12. Set request to a new request with the following properties:
    // URL
    //     request’s URL.
    request->set_url(input_request->url());

    // method
    //     request’s method.
    request->set_method(input_request->method());

    // header list
    //     A copy of request’s header list.
    auto header_list_copy = HTTP::HeaderList::create();
    for (auto& header : *input_request->header_list())
        header_list_copy->append(header);
    request->set_header_list(header_list_copy);

    // unsafe-request flag
    //     Set.
    request->set_unsafe_request(true);

    // client
    //     This’s relevant settings object.
    request->set_client(relevant_settings_object.address());

    // traversable for user prompts
    //     traversableForUserPrompts.
    if (no_traversable)
        request->set_traversable_for_user_prompts(InfrastructureRequest::TraversableForUserPrompts::NoTraversable);
    else
        request->set_traversable_for_user_prompts(InfrastructureRequest::TraversableForUserPrompts::Client);

    // priority
    //     request’s priority.
    request->set_priority(input_request->priority());

    // origin
    //     request’s origin. The propagation of the origin is only significant for navigation requests being handled by a service worker. In this scenario a request can have an origin that is different from the current client.
    request->set_origin(input_request->origin());

    // referrer
    //     request’s referrer.
    request->set_referrer(input_request->referrer());

    // referrer policy
    //     request’s referrer policy.
    request->set_referrer_policy(input_request->referrer_policy());

    // mode
    //     request’s mode.
    request->set_mode(input_request->mode());

    // credentials mode
    //     request’s credentials mode.
    request->set_credentials_mode(input_request->credentials_mode());

    // cache mode
    //     request’s cache mode.
    request->set_cache_mode(input_request->cache_mode());

    // redirect mode
    //     request’s redirect mode.
    request->set_redirect_mode(input_request->redirect_mode());

    // integrity metadata
    //     request’s integrity metadata.
    request->set_integrity_metadata(input_request->integrity_metadata());

    // keepalive
    //     request’s keepalive.
    request->set_keepalive(input_request->keepalive());

    // reload-navigation flag
    //     request’s reload-navigation flag.
    request->set_reload_navigation(input_request->reload_navigation());

    // history-navigation flag
    //     request’s history-navigation flag.
    request->set_history_navigation(input_request->history_navigation());

    // URL list
    //     A clone of request’s URL list.
    request->set_url_list(input_request->url_list());

    // initiator type
    //     "fetch".
    request->set_initiator_type(InfrastructureRequest::InitiatorType::Fetch);
}

// Step 13 of the new Request(input, init) constructor steps, when init is not empty.
void web_fetch_request_reset_for_non_empty_init(InfrastructureRequest* request)
{
    // 1. If request’s mode is "navigate", then set it to "same-origin".
    if (request->mode() == InfrastructureRequest::Mode::Navigate)
        request->set_mode(InfrastructureRequest::Mode::SameOrigin);

    // 2. Unset request’s reload-navigation flag.
    request->set_reload_navigation(false);

    // 3. Unset request’s history-navigation flag.
    request->set_history_navigation(false);

    // 4. Set request’s origin to "client".
    request->set_origin(InfrastructureRequest::Origin::Client);

    // 5. Set request’s referrer to "client".
    request->set_referrer(InfrastructureRequest::Referrer::Client);

    // 6. Set request’s referrer policy to the empty string.
    request->set_referrer_policy({});

    // 7. Set request’s URL to request’s current URL.
    request->set_url(request->current_url());

    // 8. Set request’s URL list to « request’s URL ».
    // NOTE: This is done implicitly by assigning the initial URL above.
}

// Steps 14.2 and 14.3 of the new Request(input, init) constructor steps.
bool web_fetch_request_set_referrer_from_init(InfrastructureRequest* request, void* realm, FlatPtr referrer)
{
    auto& relevant_settings_object = HTML::principal_realm_settings_object(realm_from_abi(realm));
    auto referrer_string = Utf16String::from_raw(referrer);

    // 2. If referrer is the empty string, then set request’s referrer to "no-referrer".
    if (referrer_string.is_empty()) {
        request->set_referrer(InfrastructureRequest::Referrer::NoReferrer);
        return true;
    }

    // 3. Otherwise:
    // 1. Let parsedReferrer be the result of parsing referrer with baseURL.
    auto parsed_referrer = DOMURL::parse(referrer_string.utf16_view(), relevant_settings_object.api_base_url());

    // 2. If parsedReferrer is failure, then throw a TypeError.
    if (!parsed_referrer.has_value())
        return false;

    // 3. If one of the following is true
    // - parsedReferrer’s scheme is "about" and path is the string "client"
    // - parsedReferrer’s origin is not same origin with origin
    // then set request’s referrer to "client".
    auto parsed_referrer_origin = parsed_referrer->origin();
    if ((parsed_referrer->scheme() == "about"sv && parsed_referrer->path_segment_count() == 1 && parsed_referrer->path_segments().first() == "client"sv)
        || !parsed_referrer_origin.is_same_origin(relevant_settings_object.origin())) {
        request->set_referrer(InfrastructureRequest::Referrer::Client);
    }
    // 4. Otherwise, set request’s referrer to parsedReferrer.
    else {
        request->set_referrer(parsed_referrer.release_value());
    }
    return true;
}

HTTP::HeaderList* web_fetch_request_header_list(InfrastructureRequest const* request)
{
    return &NonnullRefPtr { *request->header_list() }.leak_ref();
}

FlatPtr web_fetch_request_extract_mime_type(InfrastructureRequest const* request)
{
    auto mime_type = Infrastructure::extract_mime_type(request->header_list());
    if (!mime_type.has_value())
        return 0;
    return Utf16String::from_utf8(mime_type->serialized()).into_raw();
}

bool web_fetch_request_has_body(InfrastructureRequest const* request)
{
    return !request->body().has<Empty>();
}

void web_fetch_request_set_body(InfrastructureRequest* request, Infrastructure::Body* body)
{
    request->set_body(body->fetch_body());
}

void web_fetch_request_method(InfrastructureRequest const* request, void* bytes, void (*on_bytes)(void*, ReadonlyBytes))
{
    on_bytes(bytes, request->method().bytes());
}

void web_fetch_request_set_method(InfrastructureRequest* request, ReadonlyBytes method)
{
    request->set_method(ByteString { method });
}

bool web_fetch_request_method_is_get_or_head(InfrastructureRequest const* request)
{
    return request->method().is_one_of("GET"sv, "HEAD"sv);
}

bool web_fetch_request_method_is_cors_safelisted(InfrastructureRequest const* request)
{
    return HTTP::is_cors_safelisted_method(request->method());
}

FlatPtr web_fetch_request_url(InfrastructureRequest const* request)
{
    return serialized(request->url()).into_raw();
}

u8 web_fetch_request_destination(InfrastructureRequest const* request)
{
    auto const& destination = request->destination();
    if (!destination.has_value())
        return 0;

    switch (*destination) {
    case InfrastructureRequest::Destination::Audio:
        return 1;
    case InfrastructureRequest::Destination::AudioWorklet:
        return 2;
    case InfrastructureRequest::Destination::Document:
        return 3;
    case InfrastructureRequest::Destination::Embed:
        return 4;
    case InfrastructureRequest::Destination::Font:
        return 5;
    case InfrastructureRequest::Destination::Frame:
        return 6;
    case InfrastructureRequest::Destination::IFrame:
        return 7;
    case InfrastructureRequest::Destination::Image:
        return 8;
    case InfrastructureRequest::Destination::JSON:
        return 9;
    case InfrastructureRequest::Destination::Manifest:
        return 10;
    case InfrastructureRequest::Destination::Object:
        return 11;
    case InfrastructureRequest::Destination::PaintWorklet:
        return 12;
    case InfrastructureRequest::Destination::Report:
        return 13;
    case InfrastructureRequest::Destination::Script:
        return 14;
    case InfrastructureRequest::Destination::SharedWorker:
        return 15;
    case InfrastructureRequest::Destination::Style:
        return 16;
    case InfrastructureRequest::Destination::Text:
        return 17;
    case InfrastructureRequest::Destination::Track:
        return 18;
    case InfrastructureRequest::Destination::Video:
        return 19;
    case InfrastructureRequest::Destination::Worker:
        return 20;
    case InfrastructureRequest::Destination::XSLT:
        return 21;
    case InfrastructureRequest::Destination::ServiceWorker:
    case InfrastructureRequest::Destination::WebIdentity:
        VERIFY_NOT_REACHED();
    }
    VERIFY_NOT_REACHED();
}

// https://fetch.spec.whatwg.org/#dom-request-referrer
FlatPtr web_fetch_request_referrer(InfrastructureRequest const* request)
{
    return request->referrer().visit(
        [&](InfrastructureRequest::Referrer const& referrer) {
            switch (referrer) {
            // 1. If this’s request’s referrer is "no-referrer", then return the empty string.
            case InfrastructureRequest::Referrer::NoReferrer:
                return Utf16String {}.into_raw();
            // 2. If this’s request’s referrer is "client", then return "about:client".
            case InfrastructureRequest::Referrer::Client:
                return "about:client"_utf16.into_raw();
            default:
                VERIFY_NOT_REACHED();
            }
        },
        [&](URL::URL const& url) {
            // 3. Return this’s request’s referrer, serialized.
            return serialized(url).into_raw();
        });
}

u8 web_fetch_request_referrer_policy(InfrastructureRequest const* request)
{
    return to_underlying(request->referrer_policy());
}

void web_fetch_request_set_referrer_policy(InfrastructureRequest* request, u8 referrer_policy)
{
    request->set_referrer_policy(static_cast<ReferrerPolicy::ReferrerPolicy>(referrer_policy));
}

u8 web_fetch_request_mode(InfrastructureRequest const* request)
{
    switch (request->mode()) {
    case InfrastructureRequest::Mode::Navigate:
        return 0;
    case InfrastructureRequest::Mode::SameOrigin:
        return 1;
    case InfrastructureRequest::Mode::NoCORS:
        return 2;
    case InfrastructureRequest::Mode::CORS:
        return 3;
    case InfrastructureRequest::Mode::WebSocket:
        VERIFY_NOT_REACHED();
    }
    VERIFY_NOT_REACHED();
}

void web_fetch_request_set_mode(InfrastructureRequest* request, u8 mode)
{
    static constexpr Array modes { InfrastructureRequest::Mode::Navigate, InfrastructureRequest::Mode::SameOrigin, InfrastructureRequest::Mode::NoCORS, InfrastructureRequest::Mode::CORS };
    request->set_mode(modes[mode]);
}

u8 web_fetch_request_credentials_mode(InfrastructureRequest const* request)
{
    return to_underlying(request->credentials_mode());
}

void web_fetch_request_set_credentials_mode(InfrastructureRequest* request, u8 credentials_mode)
{
    request->set_credentials_mode(static_cast<InfrastructureRequest::CredentialsMode>(credentials_mode));
}

u8 web_fetch_request_cache_mode(InfrastructureRequest const* request)
{
    return to_underlying(request->cache_mode());
}

void web_fetch_request_set_cache_mode(InfrastructureRequest* request, u8 cache_mode)
{
    request->set_cache_mode(static_cast<HTTP::CacheMode>(cache_mode));
}

u8 web_fetch_request_redirect_mode(InfrastructureRequest const* request)
{
    return to_underlying(request->redirect_mode());
}

void web_fetch_request_set_redirect_mode(InfrastructureRequest* request, u8 redirect_mode)
{
    request->set_redirect_mode(static_cast<InfrastructureRequest::RedirectMode>(redirect_mode));
}

FlatPtr web_fetch_request_integrity_metadata(InfrastructureRequest const* request)
{
    return Utf16String { request->integrity_metadata() }.into_raw();
}

void web_fetch_request_set_integrity_metadata(InfrastructureRequest* request, FlatPtr integrity_metadata)
{
    request->set_integrity_metadata(Utf16String::from_raw(integrity_metadata));
}

bool web_fetch_request_keepalive(InfrastructureRequest const* request)
{
    return request->keepalive();
}

void web_fetch_request_set_keepalive(InfrastructureRequest* request, bool keepalive)
{
    request->set_keepalive(keepalive);
}

bool web_fetch_request_reload_navigation(InfrastructureRequest const* request)
{
    return request->reload_navigation();
}

bool web_fetch_request_history_navigation(InfrastructureRequest const* request)
{
    return request->history_navigation();
}

void web_fetch_request_set_priority(InfrastructureRequest* request, u8 priority)
{
    request->set_priority(static_cast<InfrastructureRequest::Priority>(priority));
}

void web_fetch_request_set_use_cors_preflight(InfrastructureRequest* request)
{
    request->set_use_cors_preflight(true);
}

InfrastructureRequest* web_fetch_request_clone(InfrastructureRequest const* request)
{
    return &request->clone().leak_ref();
}

bool web_fetch_body_has_source(Infrastructure::Body* body)
{
    return body->source().has_value();
}

// https://streams.spec.whatwg.org/#create-an-identity-transformstream
static GC::Ref<Streams::TransformStream> create_an_identity_transform_stream(JS::Realm& realm)
{
    // 1. Let transformStream be a new TransformStream.
    auto transform_stream = Streams::TransformStream::create(realm);

    // 2. Set up transformStream with transformAlgorithm set to an algorithm which, given chunk, enqueues chunk in
    //    transformStream.
    auto transform_algorithm = GC::create_function(GC::Heap::the(), GC::captures(realm, transform_stream), [](auto& realm, auto& transform_stream, JS::Value chunk) -> GC::Ref<WebIDL::Promise> {
        if (auto result = transform_stream->enqueue(chunk); result.is_error())
            return WebIDL::create_rejected_promise_from_exception(realm, result.release_error());
        return WebIDL::create_resolved_promise(realm, JS::js_undefined());
    });
    transform_stream->set_up(realm, transform_algorithm);

    // 3. Return transformStream.
    return transform_stream;
}

// https://streams.spec.whatwg.org/#readablestream-create-a-proxy
// NB: The proxy is a new body whose stream is the proxy of the body's stream. It keeps the body's source and length,
//     so that it can still be transmitted and recreated like the body.
Infrastructure::Body* web_fetch_body_create_proxy(void* realm, Infrastructure::Body* body)
{
    // 1. Let identityTransform be the result of creating an identity TransformStream.
    auto identity_transform = create_an_identity_transform_stream(realm_from_abi(realm));

    // 2. Return the result of stream piped through identityTransform.
    return Infrastructure::Body::create(body->stream()->piped_through(identity_transform), body->fetch_body()).ptr();
}

Infrastructure::Body* web_fetch_body_clone(void* realm, Infrastructure::Body* body)
{
    return body->clone(realm_from_abi(realm)).ptr();
}

}
