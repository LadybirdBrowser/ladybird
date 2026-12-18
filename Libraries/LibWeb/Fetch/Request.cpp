/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Heap.h>
#include <LibURL/RustIntegration.h>
#include <LibWeb/DOM/AbortSignal.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Request.h>
#include <LibWeb/Fetch/RustFFI.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWebCommon/HTML/PolicyContainers.h>

// The requests of Bindings/Rust/src/fetch/request.rs are records of libfetch_rust. These build the requests of the C++
// fetch engine from them, and read them back from those requests.

namespace Web::Fetch {

using InfrastructureRequest = Infrastructure::Request;

extern "C" {
// Defined in Bindings/Rust/src/fetch/request.rs.
Request* web_rust_fetch_request_create(InfrastructureRequest const*, u8 guard, DOM::AbortSignal*, Infrastructure::Body*);

// Called by Bindings/Rust/src/fetch/infrastructure/http/requests.rs.
InfrastructureRequest* web_fetch_request_materialize(FFI::FfiRequest const*, HTML::EnvironmentSettingsObject*, HTML::RemoteEnvironmentSettings const*, HTML::PolicyContainer const*, Infrastructure::Body*);
void web_fetch_request_describe(InfrastructureRequest const*, void* request, void (*on_request)(void*, FFI::FfiRequest const*));
bool web_fetch_request_has_body(InfrastructureRequest const*);

// Called by the Rust-started fetches of Bindings/Rust/src/html and Bindings/Rust/src/service_worker.
InfrastructureRequest* web_fetch_request_create();
void web_fetch_request_parsed_url(InfrastructureRequest const*, void* url, void (*on_url)(void*, URL::FFI::RustUrl const*));
bool web_fetch_request_concept_destination(InfrastructureRequest const*, u8* destination);
void web_fetch_request_set_referrer_policy(InfrastructureRequest*, u8);
u8 web_fetch_request_mode(InfrastructureRequest const*);
void web_fetch_request_set_mode(InfrastructureRequest*, u8);
u8 web_fetch_request_credentials_mode(InfrastructureRequest const*);
void web_fetch_request_set_credentials_mode(InfrastructureRequest*, u8);
FlatPtr web_fetch_request_integrity_metadata(InfrastructureRequest const*);
void web_fetch_request_set_integrity_metadata(InfrastructureRequest*, FlatPtr);
void web_fetch_request_set_priority(InfrastructureRequest*, u8);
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
    return *web_rust_fetch_request_create(request.ptr(), to_underlying(guard), signal.ptr(), body.ptr());
}

using FFI::FfiRequest;

static_assert(to_underlying(InfrastructureRequest::CredentialsMode::Include) == to_underlying(FFI::CredentialsMode::Include));
static_assert(to_underlying(InfrastructureRequest::Destination::Audio) == to_underlying(FFI::Destination::Audio));
static_assert(to_underlying(InfrastructureRequest::Destination::Script) == to_underlying(FFI::Destination::Script));
static_assert(to_underlying(InfrastructureRequest::Destination::WebIdentity) == to_underlying(FFI::Destination::WebIdentity));
static_assert(to_underlying(InfrastructureRequest::Destination::XSLT) == to_underlying(FFI::Destination::Xslt));
static_assert(to_underlying(InfrastructureRequest::Initiator::XSLT) == to_underlying(FFI::Initiator::Xslt));
static_assert(to_underlying(InfrastructureRequest::InitiatorType::Link) == to_underlying(FFI::InitiatorType::Link));
static_assert(to_underlying(InfrastructureRequest::InitiatorType::Other) == to_underlying(FFI::InitiatorType::Other));
static_assert(to_underlying(InfrastructureRequest::Mode::Navigate) == to_underlying(FFI::Mode::Navigate));
static_assert(to_underlying(InfrastructureRequest::Mode::WebSocket) == to_underlying(FFI::Mode::WebSocket));
static_assert(to_underlying(InfrastructureRequest::ParserMetadata::NotParserInserted) == to_underlying(FFI::ParserMetadata::NotParserInserted));
static_assert(to_underlying(InfrastructureRequest::RedirectMode::Manual) == to_underlying(FFI::RedirectMode::Manual));
static_assert(to_underlying(InfrastructureRequest::ResponseTainting::Opaque) == to_underlying(FFI::ResponseTainting::Opaque));
static_assert(to_underlying(InfrastructureRequest::ServiceWorkersMode::None) == to_underlying(FFI::ServiceWorkersMode::None));
static_assert(to_underlying(InfrastructureRequest::TraversableForUserPrompts::Client) == to_underlying(FFI::TraversableForUserPrompts::Client));
static_assert(to_underlying(InfrastructureRequest::Priority::Auto) == to_underlying(FFI::Priority::Auto));
static_assert(to_underlying(InfrastructureRequest::Referrer::Client) == to_underlying(FFI::ReferrerKind::Client));
static_assert(to_underlying(ReferrerPolicy::ReferrerPolicy::UnsafeURL) == to_underlying(FFI::ReferrerPolicy::UnsafeUrl));
static_assert(to_underlying(HTTP::CacheMode::OnlyIfCached) == 5);

static Vector<URL::URL> url_list_from(ReadonlySpan<URL::FFI::RustUrl> rust_urls)
{
    Vector<URL::URL> urls;
    urls.ensure_capacity(rust_urls.size());
    for (auto const& rust_url : rust_urls) {
        URL::URL url;
        url.set_from_rust(rust_url);
        urls.unchecked_append(move(url));
    }
    return urls;
}

// A request of the C++ fetch engine with the fields of the request of Rust, which the caller takes a reference to.
InfrastructureRequest* web_fetch_request_materialize(FfiRequest const* ffi_request, HTML::EnvironmentSettingsObject* settings_object, HTML::RemoteEnvironmentSettings const* remote_settings, HTML::PolicyContainer const* policy_container, Infrastructure::Body* body)
{
    auto const& from = *ffi_request;
    auto request = InfrastructureRequest::create();

    Vector<HTTP::Header> headers;
    headers.ensure_capacity(from.header_list.size());
    for (auto const& header : from.header_list)
        headers.unchecked_append({ ByteString { header.name }, ByteString { header.value } });

    request->set_method(ByteString { from.method });
    request->set_local_urls_only(from.local_urls_only);
    request->set_header_list(HTTP::HeaderList::create(move(headers)));
    request->set_unsafe_request(from.unsafe_request);
    if (body)
        request->set_body(body->fetch_body());
    if (settings_object)
        request->set_client(settings_object->address());
    else if (remote_settings)
        request->set_client(NonnullRefPtr { *remote_settings });
    request->set_traversable_for_user_prompts(static_cast<InfrastructureRequest::TraversableForUserPrompts>(from.traversable_for_user_prompts));
    request->set_keepalive(from.keepalive);
    if (from.has_initiator_type)
        request->set_initiator_type(static_cast<InfrastructureRequest::InitiatorType>(from.initiator_type));
    request->set_service_workers_mode(static_cast<InfrastructureRequest::ServiceWorkersMode>(from.service_workers_mode));
    if (from.has_initiator)
        request->set_initiator(static_cast<InfrastructureRequest::Initiator>(from.initiator));
    if (from.has_destination)
        request->set_destination(static_cast<InfrastructureRequest::Destination>(from.destination));
    if (from.has_original_destination)
        request->set_original_destination(static_cast<InfrastructureRequest::Destination>(from.original_destination));
    request->set_priority(static_cast<InfrastructureRequest::Priority>(from.priority));
    if (from.origin)
        request->set_origin(URL::RustIntegration::origin_from_ffi(*from.origin));
    if (from.top_level_navigation_initiator_origin)
        request->set_top_level_navigation_initiator_origin(URL::RustIntegration::origin_from_ffi(*from.top_level_navigation_initiator_origin));
    if (policy_container)
        request->set_policy_container(NonnullRefPtr { *policy_container });
    if (from.referrer_url) {
        URL::URL referrer;
        referrer.set_from_rust(*from.referrer_url);
        request->set_referrer(move(referrer));
    } else {
        request->set_referrer(static_cast<InfrastructureRequest::Referrer>(from.referrer));
    }
    request->set_referrer_policy(static_cast<ReferrerPolicy::ReferrerPolicy>(from.referrer_policy));
    request->set_mode(static_cast<InfrastructureRequest::Mode>(from.mode));
    request->set_use_cors_preflight(from.use_cors_preflight);
    request->set_credentials_mode(static_cast<InfrastructureRequest::CredentialsMode>(from.credentials_mode));
    request->set_use_url_credentials(from.use_url_credentials);
    request->set_cache_mode(static_cast<HTTP::CacheMode>(from.cache_mode));
    request->set_redirect_mode(static_cast<InfrastructureRequest::RedirectMode>(from.redirect_mode));
    request->set_integrity_metadata(Utf16String::from_raw(from.integrity_metadata));
    request->set_cryptographic_nonce_metadata(Utf16String::from_raw(from.cryptographic_nonce_metadata));
    if (from.has_parser_metadata)
        request->set_parser_metadata(static_cast<InfrastructureRequest::ParserMetadata>(from.parser_metadata));
    request->set_reload_navigation(from.reload_navigation);
    request->set_history_navigation(from.history_navigation);
    request->set_user_activation(from.user_activation);
    request->set_render_blocking(from.render_blocking);
    request->set_url_list(url_list_from(from.url_list));
    request->set_redirect_chain(url_list_from(from.redirect_chain));
    request->set_redirect_count(from.redirect_count);
    request->set_response_tainting(static_cast<InfrastructureRequest::ResponseTainting>(from.response_tainting));
    request->set_prevent_no_cache_cache_control_header_modification(from.prevent_no_cache_cache_control_header_modification);
    request->set_done(from.done);
    request->set_timing_allow_failed(from.timing_allow_failed);

    // NB: The other fields of a request of the C++ engine have no counterpart in the request of Rust. The engine and the
    //     C++ navigation code set them, and a request of the Fetch API never has them: the client snapshot, the reserved
    //     client snapshot, the replaces client id, the child navigable navigation, the observed navigation, the
    //     generated header overrides, the redirect chain id, the reloaded document same-site status, the
    //     user-agent-initiated, form submission, text directive user activation and browsing context group flags, the
    //     keepalive quota reservation, the navigation timing allow values list, the request time and the network
    //     observation.
    return &request.leak_ref();
}

static void lend_origin(URL::Origin const* origin, Function<void(URL::FFI::FfiOrigin const*)> const& callback)
{
    if (!origin) {
        callback(nullptr);
        return;
    }
    URL::RustIntegration::lend_origin_to_ffi(*origin, [&](URL::FFI::FfiOrigin const& ffi_origin) { callback(&ffi_origin); });
}

static Vector<URL::FFI::RustUrl> lend_url_list(Vector<URL::URL> const& urls)
{
    Vector<URL::FFI::RustUrl> rust_urls;
    rust_urls.ensure_capacity(urls.size());
    for (auto const& url : urls)
        rust_urls.unchecked_append(url.to_rust());
    return rust_urls;
}

// Lends the fields of a request of the C++ fetch engine to on_request, for a request of Rust.
void web_fetch_request_describe(InfrastructureRequest const* request, void* context, void (*on_request)(void*, FfiRequest const*))
{
    auto const& from = *request;

    Vector<FFI::FfiHeader> headers;
    headers.ensure_capacity(from.header_list()->headers().size());
    for (auto const& header : *from.header_list())
        headers.unchecked_append({ header.name.bytes(), header.value.bytes() });
    auto url_list = lend_url_list(from.url_list());
    auto redirect_chain = lend_url_list(from.redirect_chain());
    auto const* referrer_url = from.referrer().get_pointer<URL::URL>();
    Optional<URL::FFI::RustUrl> rust_referrer_url;
    if (referrer_url)
        rust_referrer_url = referrer_url->to_rust();
    auto const* origin = from.origin().get_pointer<URL::Origin>();

    auto const& top_level_navigation_initiator_origin = from.top_level_navigation_initiator_origin();
    lend_origin(origin, [&](URL::FFI::FfiOrigin const* ffi_origin) {
        lend_origin(top_level_navigation_initiator_origin.has_value() ? &*top_level_navigation_initiator_origin : nullptr, [&](URL::FFI::FfiOrigin const* ffi_top_level_navigation_initiator_origin) {
            // NB: The client, the policy container and the body are not lent. A request of the Fetch API that C++
            //     creates from a request of the engine is given its body by the caller, and nothing reads its client or
            //     policy container: fetching it fetches a new request (step 12 of the Request constructor steps).
            //     The traversable for user prompts of the engine's request can also be the id of a traversable of
            //     another process, which this reads as "client".
            FfiRequest ffi_request {
                .method = from.method().bytes(),
                .local_urls_only = from.local_urls_only(),
                .header_list = headers.span(),
                .unsafe_request = from.unsafe_request(),
                .traversable_for_user_prompts = from.traversable_for_user_prompts().has<InfrastructureRequest::TraversableForUserPrompts>()
                    ? static_cast<FFI::TraversableForUserPrompts>(from.traversable_for_user_prompts().get<InfrastructureRequest::TraversableForUserPrompts>())
                    : FFI::TraversableForUserPrompts::Client,
                .keepalive = from.keepalive(),
                .has_initiator_type = from.initiator_type().has_value(),
                .initiator_type = static_cast<FFI::InitiatorType>(from.initiator_type().value_or({})),
                .service_workers_mode = static_cast<FFI::ServiceWorkersMode>(from.service_workers_mode()),
                .has_initiator = from.initiator().has_value(),
                .initiator = static_cast<FFI::Initiator>(from.initiator().value_or({})),
                .has_destination = from.destination().has_value(),
                .destination = static_cast<FFI::Destination>(from.destination().value_or({})),
                .has_original_destination = from.original_destination().has_value(),
                .original_destination = static_cast<FFI::Destination>(from.original_destination().value_or({})),
                .priority = static_cast<FFI::Priority>(from.priority()),
                .origin = ffi_origin,
                .top_level_navigation_initiator_origin = ffi_top_level_navigation_initiator_origin,
                .referrer = referrer_url ? FFI::ReferrerKind::Url : static_cast<FFI::ReferrerKind>(from.referrer().get<InfrastructureRequest::Referrer>()),
                .referrer_url = rust_referrer_url.has_value() ? &*rust_referrer_url : nullptr,
                .referrer_policy = static_cast<FFI::ReferrerPolicy>(from.referrer_policy()),
                .mode = static_cast<FFI::Mode>(from.mode()),
                .use_cors_preflight = from.use_cors_preflight(),
                .credentials_mode = static_cast<FFI::CredentialsMode>(from.credentials_mode()),
                .use_url_credentials = from.use_url_credentials(),
                .cache_mode = to_underlying(from.cache_mode()),
                .redirect_mode = static_cast<FFI::RedirectMode>(from.redirect_mode()),
                .integrity_metadata = from.integrity_metadata().raw_identity(),
                .cryptographic_nonce_metadata = from.cryptographic_nonce_metadata().raw_identity(),
                .has_parser_metadata = from.parser_metadata().has_value(),
                .parser_metadata = static_cast<FFI::ParserMetadata>(from.parser_metadata().value_or({})),
                .reload_navigation = from.reload_navigation(),
                .history_navigation = from.history_navigation(),
                .user_activation = from.user_activation(),
                .render_blocking = from.render_blocking(),
                .url_list = url_list.span(),
                .redirect_chain = redirect_chain.span(),
                .redirect_count = from.redirect_count(),
                .response_tainting = static_cast<FFI::ResponseTainting>(from.response_tainting()),
                .prevent_no_cache_cache_control_header_modification = from.prevent_no_cache_cache_control_header_modification(),
                .done = from.done(),
                .timing_allow_failed = from.timing_allow_failed(),
            };
            on_request(context, &ffi_request);
        });
    });
}

// https://fetch.spec.whatwg.org/#concept-request-body
// NB: The fetch engine sets the body of the request it fetches to null when a redirect turns it into a GET.
bool web_fetch_request_has_body(InfrastructureRequest const* request)
{
    return !request->body().has<Empty>();
}

InfrastructureRequest* web_fetch_request_create()
{
    return &InfrastructureRequest::create().leak_ref();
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

FlatPtr web_fetch_request_integrity_metadata(InfrastructureRequest const* request)
{
    return Utf16String { request->integrity_metadata() }.into_raw();
}

void web_fetch_request_set_integrity_metadata(InfrastructureRequest* request, FlatPtr integrity_metadata)
{
    request->set_integrity_metadata(Utf16String::from_raw(integrity_metadata));
}

void web_fetch_request_set_priority(InfrastructureRequest* request, u8 priority)
{
    request->set_priority(static_cast<InfrastructureRequest::Priority>(priority));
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
