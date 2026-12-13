/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Heap.h>
#include <LibHTTP/Method.h>
#include <LibWeb/DOM/AbortSignal.h>
#include <LibWeb/DOMURL/DOMURL.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Request.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Streams/ReadableStream.h>
#include <LibWeb/WebIDL/Promise.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/MIME.h>
#include <LibWebCommon/HTML/PolicyContainers.h>

// The requests that the Request objects in Bindings/Rust/src/fetch/request.rs hold, which are C++ objects. The
// enumerations cross as the index of their value in Fetch/Request.idl.

namespace Web::Fetch {

using InfrastructureRequest = Infrastructure::Request;

extern "C" {
// Defined in Bindings/Rust/src/fetch/request.rs.
Request* web_rust_fetch_request_create(InfrastructureRequest*, u8 guard, DOM::AbortSignal*, Infrastructure::Body*);
InfrastructureRequest* web_rust_fetch_request_request(Request const*);
DOM::AbortSignal* web_rust_fetch_request_signal(Request const*);
Infrastructure::Body* web_rust_fetch_request_body(Request const*);

// Declared in Bindings/Rust/src/fetch/infrastructure/http/requests.rs.
InfrastructureRequest* web_fetch_request_create();
u8 web_fetch_request_create_with_parsed_url(HTML::EnvironmentSettingsObject*, FlatPtr input, InfrastructureRequest** out_request);
void web_fetch_request_initialize_from(InfrastructureRequest*, InfrastructureRequest const* input, HTML::EnvironmentSettingsObject*, bool no_traversable);
void web_fetch_request_reset_for_non_empty_init(InfrastructureRequest*);
bool web_fetch_request_set_referrer_from_init(InfrastructureRequest*, HTML::EnvironmentSettingsObject*, FlatPtr referrer);
HTTP::HeaderList* web_fetch_request_header_list(InfrastructureRequest const*);
FlatPtr web_fetch_request_extract_mime_type(InfrastructureRequest const*);
// NB: Matches RequestFlag in Bindings/Rust/src/fetch/infrastructure/http/requests.rs.
enum class RequestFlag : u8 {
    HasBody,
    MethodIsGetOrHead,
    MethodIsCorsSafelisted,
    Keepalive,
    ReloadNavigation,
    HistoryNavigation,
};
bool web_fetch_request_flag(InfrastructureRequest const*, RequestFlag);
void web_fetch_request_set_body(InfrastructureRequest*, Infrastructure::Body*);
void web_fetch_request_method(InfrastructureRequest const*, void* bytes, void (*on_bytes)(void*, ReadonlyBytes));
void web_fetch_request_set_method(InfrastructureRequest*, ReadonlyBytes);
FlatPtr web_fetch_request_url(InfrastructureRequest const*);
void web_fetch_request_parsed_url(InfrastructureRequest const*, void* url, void (*on_url)(void*, URL::FFI::RustUrl const*));
u8 web_fetch_request_destination(InfrastructureRequest const*);
bool web_fetch_request_concept_destination(InfrastructureRequest const*, u8* destination);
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
void web_fetch_request_set_keepalive(InfrastructureRequest*, bool);
void web_fetch_request_set_priority(InfrastructureRequest*, u8);
void web_fetch_request_set_use_cors_preflight(InfrastructureRequest*);
void web_fetch_request_set_url(InfrastructureRequest*, URL::FFI::RustUrl const*);
void web_fetch_request_set_client(InfrastructureRequest*, HTML::EnvironmentSettingsObject*);
void web_fetch_request_set_remote_client(InfrastructureRequest*, HTML::RemoteEnvironmentSettings const*);
void web_fetch_request_set_destination(InfrastructureRequest*, u8);
void web_fetch_request_set_initiator(InfrastructureRequest*, u8);
void web_fetch_request_set_policy_container(InfrastructureRequest*, HTML::PolicyContainer*);
void web_fetch_request_set_initiator_type(InfrastructureRequest*, u8);
void web_fetch_request_set_referrer_url(InfrastructureRequest*, URL::FFI::RustUrl const*);
void web_fetch_request_set_cryptographic_nonce_metadata(InfrastructureRequest*, FlatPtr);
void web_fetch_request_set_parser_metadata(InfrastructureRequest*, u8);
void web_fetch_request_set_render_blocking(InfrastructureRequest*, bool);
void web_fetch_request_set_use_url_credentials(InfrastructureRequest*, bool);
InfrastructureRequest* web_fetch_request_clone(InfrastructureRequest const*);
bool web_fetch_body_has_source(Infrastructure::Body*);
Infrastructure::Body* web_fetch_body_create_with_stream(Infrastructure::Body*, Streams::ReadableStream*);
Infrastructure::Body* web_fetch_body_clone(HTML::EnvironmentSettingsObject*, Infrastructure::Body*);
}

// https://fetch.spec.whatwg.org/#request-create
GC::Ref<Request> Request::create(NonnullRefPtr<InfrastructureRequest> request, Headers::Guard guard, GC::Ref<DOM::AbortSignal> signal, GC::Ptr<Infrastructure::Body> body)
{
    return *web_rust_fetch_request_create(&request.leak_ref(), to_underlying(guard), signal.ptr(), body.ptr());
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
u8 web_fetch_request_create_with_parsed_url(HTML::EnvironmentSettingsObject* settings_object, FlatPtr input, InfrastructureRequest** out_request)
{
    // 1. Let parsedURL be the result of parsing input with baseURL.
    auto base_url = settings_object->api_base_url();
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
void web_fetch_request_initialize_from(InfrastructureRequest* request, InfrastructureRequest const* input_request, HTML::EnvironmentSettingsObject* settings_object, bool no_traversable)
{
    auto& relevant_settings_object = *settings_object;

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

    // AD-HOC: Remember the destination of the request, so that a navigation request that a service worker fetches again
    //         still gets the cookies of one.
    request->set_original_destination(input_request->destination().has_value() ? input_request->destination() : input_request->original_destination());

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
    request->set_redirect_chain(input_request->redirect_chain());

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
    request->set_redirect_chain({});
}

// Steps 14.2 and 14.3 of the new Request(input, init) constructor steps.
bool web_fetch_request_set_referrer_from_init(InfrastructureRequest* request, HTML::EnvironmentSettingsObject* settings_object, FlatPtr referrer)
{
    auto& relevant_settings_object = *settings_object;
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

bool web_fetch_request_flag(InfrastructureRequest const* request, RequestFlag flag)
{
    switch (flag) {
    case RequestFlag::HasBody:
        return !request->body().has<Empty>();
    case RequestFlag::MethodIsGetOrHead:
        return request->method().is_one_of("GET"sv, "HEAD"sv);
    case RequestFlag::MethodIsCorsSafelisted:
        return HTTP::is_cors_safelisted_method(request->method());
    case RequestFlag::Keepalive:
        return request->keepalive();
    case RequestFlag::ReloadNavigation:
        return request->reload_navigation();
    case RequestFlag::HistoryNavigation:
        return request->history_navigation();
    }
    VERIFY_NOT_REACHED();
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

FlatPtr web_fetch_request_url(InfrastructureRequest const* request)
{
    return serialized(request->url()).into_raw();
}

void web_fetch_request_parsed_url(InfrastructureRequest const* request, void* url, void (*on_url)(void*, URL::FFI::RustUrl const*))
{
    auto const& request_url = request->url();
    auto rust_url = request_url.to_rust();
    on_url(url, &rust_url);
}

bool web_fetch_request_concept_destination(InfrastructureRequest const* request, u8* destination)
{
    if (!request->destination().has_value())
        return false;
    *destination = static_cast<u8>(*request->destination());
    return true;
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

InfrastructureRequest::Mode request_mode_from_idl_index(u8 mode)
{
    static constexpr Array modes { InfrastructureRequest::Mode::Navigate, InfrastructureRequest::Mode::SameOrigin, InfrastructureRequest::Mode::NoCORS, InfrastructureRequest::Mode::CORS };
    return modes[mode];
}

void web_fetch_request_set_mode(InfrastructureRequest* request, u8 mode)
{
    request->set_mode(request_mode_from_idl_index(mode));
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

void web_fetch_request_set_keepalive(InfrastructureRequest* request, bool keepalive)
{
    request->set_keepalive(keepalive);
}

void web_fetch_request_set_priority(InfrastructureRequest* request, u8 priority)
{
    request->set_priority(static_cast<InfrastructureRequest::Priority>(priority));
}

void web_fetch_request_set_use_cors_preflight(InfrastructureRequest* request)
{
    request->set_use_cors_preflight(true);
}

void web_fetch_request_set_url(InfrastructureRequest* request, URL::FFI::RustUrl const* rust_url)
{
    URL::URL url;
    url.set_from_rust(*rust_url);
    request->set_url(move(url));
}

void web_fetch_request_set_client(InfrastructureRequest* request, HTML::EnvironmentSettingsObject* settings_object)
{
    request->set_client(settings_object->address());
}

void web_fetch_request_set_remote_client(InfrastructureRequest* request, HTML::RemoteEnvironmentSettings const* settings)
{
    request->set_client(NonnullRefPtr { *settings });
}

void web_fetch_request_set_destination(InfrastructureRequest* request, u8 destination)
{
    static_assert(to_underlying(InfrastructureRequest::Destination::Script) == 13);
    static_assert(to_underlying(InfrastructureRequest::Destination::XSLT) == 22);
    request->set_destination(static_cast<InfrastructureRequest::Destination>(destination));
}

void web_fetch_request_set_initiator(InfrastructureRequest* request, u8 initiator)
{
    static_assert(to_underlying(InfrastructureRequest::Initiator::Prefetch) == 3);
    request->set_initiator(static_cast<InfrastructureRequest::Initiator>(initiator));
}

void web_fetch_request_set_policy_container(InfrastructureRequest* request, HTML::PolicyContainer* policy_container)
{
    request->set_policy_container(NonnullRefPtr { *policy_container });
}

void web_fetch_request_set_initiator_type(InfrastructureRequest* request, u8 initiator_type)
{
    static_assert(to_underlying(InfrastructureRequest::InitiatorType::CSS) == 3);
    static_assert(to_underlying(InfrastructureRequest::InitiatorType::EarlyHint) == 4);
    static_assert(to_underlying(InfrastructureRequest::InitiatorType::Link) == 13);
    static_assert(to_underlying(InfrastructureRequest::InitiatorType::Script) == 16);
    static_assert(to_underlying(InfrastructureRequest::InitiatorType::Other) == 20);
    request->set_initiator_type(static_cast<InfrastructureRequest::InitiatorType>(initiator_type));
}

void web_fetch_request_set_referrer_url(InfrastructureRequest* request, URL::FFI::RustUrl const* rust_url)
{
    URL::URL url;
    url.set_from_rust(*rust_url);
    request->set_referrer(move(url));
}

void web_fetch_request_set_cryptographic_nonce_metadata(InfrastructureRequest* request, FlatPtr nonce)
{
    request->set_cryptographic_nonce_metadata(Utf16String::from_raw(nonce));
}

void web_fetch_request_set_parser_metadata(InfrastructureRequest* request, u8 parser_metadata)
{
    static_assert(to_underlying(InfrastructureRequest::ParserMetadata::NotParserInserted) == 1);
    request->set_parser_metadata(static_cast<InfrastructureRequest::ParserMetadata>(parser_metadata));
}

void web_fetch_request_set_render_blocking(InfrastructureRequest* request, bool render_blocking)
{
    request->set_render_blocking(render_blocking);
}

void web_fetch_request_set_use_url_credentials(InfrastructureRequest* request, bool use_url_credentials)
{
    request->set_use_url_credentials(use_url_credentials);
}

InfrastructureRequest* web_fetch_request_clone(InfrastructureRequest const* request)
{
    return &request->clone().leak_ref();
}

bool web_fetch_body_has_source(Infrastructure::Body* body)
{
    return body->source().has_value();
}

Infrastructure::Body* web_fetch_body_create_with_stream(Infrastructure::Body* body, Streams::ReadableStream* stream)
{
    return Infrastructure::Body::create(*stream, body->fetch_body()).ptr();
}

Infrastructure::Body* web_fetch_body_clone(HTML::EnvironmentSettingsObject* settings_object, Infrastructure::Body* body)
{
    return body->clone(*settings_object).ptr();
}

}
