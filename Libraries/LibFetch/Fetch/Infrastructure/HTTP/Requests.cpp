/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/CharacterTypes.h>
#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibTextCodec/Encoder.h>
#include <LibWebCommon/HTML/PolicyContainers.h>

namespace Web::Fetch::Infrastructure {

extern "C" {

// Called by LibWeb/Bindings/Rust/src/fetch/infrastructure/http/requests.rs.
FETCH_API bool web_fetch_request_done(Request*);
FETCH_API void web_fetch_request_set_header(Request*, ReadonlyBytes name, ReadonlyBytes value);
FETCH_API void web_fetch_request_delete_header(Request*, ReadonlyBytes name);
FETCH_API void web_fetch_request_set_service_workers_mode(Request*, u8 service_workers_mode);
FETCH_API void web_fetch_request_set_cache_mode(Request*, HTTP::CacheMode);
FETCH_API void web_fetch_request_ref(Request*);
FETCH_API void web_fetch_request_unref(Request*);
}

NonnullRefPtr<Request> Request::create()
{
    return adopt_ref(*new Request(HTTP::HeaderList::create()));
}

Request::Request(NonnullRefPtr<HTTP::HeaderList> header_list)
    : m_header_list(move(header_list))
    , m_request_time(UnixDateTime::now())
{
}

Request::~Request() = default;

NonnullRefPtr<NetworkObservation> Request::ensure_network_observation()
{
    if (!m_network_observation)
        m_network_observation = NetworkObservation::create();
    return *m_network_observation;
}

// https://fetch.spec.whatwg.org/#concept-request-url
URL::URL& Request::url()
{
    // A request has an associated URL (a URL).
    // NOTE: Implementations are encouraged to make this a pointer to the first URL in request’s URL list. It is provided as a distinct field solely for the convenience of other standards hooking into Fetch.
    VERIFY(!m_url_list.is_empty());
    return m_url_list.first();
}

// https://fetch.spec.whatwg.org/#concept-request-url
URL::URL const& Request::url() const
{
    return const_cast<Request&>(*this).url();
}

// https://fetch.spec.whatwg.org/#concept-request-current-url
URL::URL& Request::current_url()
{
    // A request has an associated current URL. It is a pointer to the last URL in request’s URL list.
    VERIFY(!m_url_list.is_empty());
    return m_url_list.last();
}

// https://fetch.spec.whatwg.org/#concept-request-current-url
URL::URL const& Request::current_url() const
{
    return const_cast<Request&>(*this).current_url();
}

void Request::set_url(URL::URL url)
{
    // Sometimes setting the URL and URL list are done as two distinct steps in the spec,
    // but since we know the URL is always the URL list's first item and doesn't change later
    // on, we can combine them.
    if (!m_url_list.is_empty())
        m_url_list.clear();
    m_url_list.append(move(url));
}

void Request::set_policy_container(PolicyContainerType policy_container)
{
    m_policy_container = move(policy_container);
}

void Request::set_policy_container(NonnullRefPtr<HTML::PolicyContainer const> policy_container)
{
    m_policy_container = move(policy_container);
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.2
HTTP::Cookie::SameSiteStatus Request::same_site_status() const
{
    using HTTP::Cookie::SameSiteStatus;

    // 1. The request is not the result of a reload navigation triggered through a user interface element (as defined by
    //    the user agent; e.g., a request triggered by the user clicking a refresh button on a toolbar).
    if (m_reloaded_document_same_site_status.has_value()) {
        // Requests which are the result of a reload navigation triggered through a user interface element are same-site
        // if the reloaded document was originally navigated to via a same-site request. A request that is not "same-site"
        // is instead "cross-site".
        return *m_reloaded_document_same_site_status;
    }

    // 2. The request's current url's origin is same-site with the request's client's "site for cookies" (which is an
    //    origin), or if the request has no client or the request's client is null.
    if (!m_client_snapshot)
        return SameSiteStatus::SameSite;

    // AD-HOC: Check every URL of the redirect chain, not only the current one, as tested by cookies/samesite.
    auto const& site_for_cookies = m_client_snapshot->site_for_cookies;
    auto every_url_is_same_site_with = [&](URL::Origin const& origin) {
        auto result = true;
        for_each_url_from_redirect_chain_on([&](URL::URL const& url) {
            result = url.origin().is_same_site(origin);
            return result ? IterationDecision::Continue : IterationDecision::Break;
        });
        return result;
    };
    if (!every_url_is_same_site_with(site_for_cookies))
        return SameSiteStatus::CrossSite;

    // AD-HOC: A service worker that fetches a navigation request again becomes the request's client, while the request
    //         keeps the origin of whoever started the navigation. That origin has to be same-site with its URLs too.
    if (auto const* initiator_origin = initiator_origin_other_than_client(); initiator_origin && !every_url_is_same_site_with(*initiator_origin))
        return SameSiteStatus::CrossSite;

    return SameSiteStatus::SameSite;
}

URL::Origin const* Request::initiator_origin_other_than_client() const
{
    if (!m_client_snapshot || m_client_snapshot->is_service_worker == ClientContext::IsServiceWorker::No)
        return nullptr;
    auto const* origin = m_origin.get_pointer<URL::Origin>();
    if (!origin || origin->is_same_origin(m_client_snapshot->origin))
        return nullptr;
    return origin;
}

HTTP::Cookie::SameSiteContext Request::same_site_context() const
{
    // AD-HOC: A top-level navigation request that a service worker fetches again is still one, though a new Request
    //         object does not take over its destination.
    auto is_top_level_navigation = m_mode == Mode::Navigate
        && (m_destination == Destination::Document || (!m_destination.has_value() && m_original_destination == Destination::Document));
    return {
        .status = same_site_status(),
        .is_top_level_navigation = is_top_level_navigation || m_uses_top_level_navigation_state,
        .is_safe_method = m_method.is_one_of("GET"sv, "HEAD"sv, "OPTIONS"sv, "TRACE"sv),
    };
}

// https://fetch.spec.whatwg.org/#request-destination-script-like
bool Request::destination_is_script_like() const
{
    return m_destination.has_value() && Infrastructure::destination_is_script_like(*m_destination);
}

// https://fetch.spec.whatwg.org/#subresource-request
bool Request::is_subresource_request() const
{
    // A subresource request is a request whose destination is "audio", "audioworklet", "font", "image", "json", "manifest", "paintworklet", "script", "style", "text", "track", "video", "xslt", or the empty string.
    static constexpr Array subresource_request_destinations = {
        Destination::Audio,
        Destination::AudioWorklet,
        Destination::Font,
        Destination::Image,
        Destination::JSON,
        Destination::Manifest,
        Destination::PaintWorklet,
        Destination::Script,
        Destination::Style,
        Destination::Text,
        Destination::Track,
        Destination::Video,
        Destination::XSLT,
    };
    return any_of(subresource_request_destinations, [this](auto destination) {
        return m_destination == destination;
    }) || !m_destination.has_value();
}

// https://fetch.spec.whatwg.org/#non-subresource-request
bool Request::is_non_subresource_request() const
{
    // A non-subresource request is a request whose destination is "document", "embed", "frame", "iframe", "object",
    // "report", "serviceworker", "sharedworker", or "worker".
    static constexpr Array non_subresource_request_destinations = {
        Destination::Document,
        Destination::Embed,
        Destination::Frame,
        Destination::IFrame,
        Destination::Object,
        Destination::Report,
        Destination::ServiceWorker,
        Destination::SharedWorker,
        Destination::Worker,
    };
    return any_of(non_subresource_request_destinations, [this](auto destination) {
        return m_destination == destination;
    });
}

// https://fetch.spec.whatwg.org/#navigation-request
bool Request::is_navigation_request() const
{
    // A navigation request is a request whose destination is "document", "embed", "frame", "iframe", or "object".
    static constexpr Array navigation_request_destinations = {
        Destination::Document,
        Destination::Embed,
        Destination::Frame,
        Destination::IFrame,
        Destination::Object,
    };
    return any_of(navigation_request_destinations, [this](auto destination) {
        return m_destination == destination;
    });
}

// https://fetch.spec.whatwg.org/#concept-request-tainted-origin
RedirectTaint Request::redirect_taint() const
{
    // 1. Assert: request’s origin is not "client".
    if (auto const* origin = m_origin.get_pointer<Origin>())
        VERIFY(*origin != Origin::Client);

    // 2. Let lastURL be null.
    Optional<URL::URL const&> last_url;

    // 3. Let taint be "same-origin".
    auto taint = RedirectTaint::SameOrigin;

    // 4. For each url of request’s URL list:
    // AD-HOC: The URLs of the request's redirect chain come before them.
    for_each_url_from_redirect_chain_on([&](URL::URL const& url) {
        // 1. If lastURL is null, then set lastURL to url and continue.
        if (!last_url.has_value()) {
            last_url = url;
            return IterationDecision::Continue;
        }

        // 2. If url’s origin is not same site with lastURL’s origin and request’s origin is not same site with
        //    lastURL’s origin, then return "cross-site".
        auto const* request_origin = m_origin.get_pointer<URL::Origin>();
        if (!url.origin().is_same_site(last_url->origin())
            && (request_origin == nullptr || !request_origin->is_same_site(last_url->origin()))) {
            taint = RedirectTaint::CrossSite;
            return IterationDecision::Break;
        }

        // 3. If url’s origin is not same origin with lastURL’s origin and request’s origin is not same origin with
        //    lastURL’s origin, then set taint to "same-site".
        if (!url.origin().is_same_origin(last_url->origin())
            && (request_origin == nullptr || !request_origin->is_same_origin(last_url->origin()))) {
            taint = RedirectTaint::SameSite;
        }

        // 4. Set lastURL to url.
        last_url = url;
        return IterationDecision::Continue;
    });

    // 5. Return taint.
    return taint;
}

// https://fetch.spec.whatwg.org/#serializing-a-request-origin
String Request::serialize_origin() const
{
    // 1. Assert: request’s origin is not "client".
    if (auto const* origin = m_origin.get_pointer<Origin>())
        VERIFY(*origin != Origin::Client);

    // 2. If request’s redirect-taint is not "same-origin", then return "null".
    if (redirect_taint() != RedirectTaint::SameOrigin)
        return "null"_string;

    // 3. Return request’s origin, serialized.
    return m_origin.get<URL::Origin>().serialize();
}

// https://fetch.spec.whatwg.org/#byte-serializing-a-request-origin
ByteString Request::byte_serialize_origin() const
{
    // Byte-serializing a request origin, given a request request, is to return the result of serializing a request
    // origin with request, isomorphic encoded.
    return TextCodec::isomorphic_encode(serialize_origin());
}

// https://fetch.spec.whatwg.org/#concept-request-clone
NonnullRefPtr<Request> Request::clone() const
{
    // To clone a request request, run these steps:
    // 1. Let newRequest be a copy of request, except for its body.
    auto new_request = Infrastructure::Request::create();
    new_request->set_method(m_method);
    new_request->set_local_urls_only(m_local_urls_only);
    for (auto const& header : *m_header_list)
        new_request->header_list()->append(header);
    new_request->set_unsafe_request(m_unsafe_request);
    new_request->set_client(m_client);
    new_request->set_client_snapshot(m_client_snapshot);
    new_request->set_child_navigable_navigation(m_child_navigable_navigation);
    new_request->set_observed_navigation(m_observed_navigation);
    new_request->set_generated_header_overrides(m_generated_header_overrides);
    new_request->set_reserved_client_snapshot(m_reserved_client_snapshot);
    new_request->set_replaces_client_id(m_replaces_client_id);
    new_request->set_traversable_for_user_prompts(m_traversable_for_user_prompts);
    new_request->set_keepalive(m_keepalive);
    new_request->set_initiator_type(m_initiator_type);
    new_request->set_redirect_chain_id(m_redirect_chain_id);
    new_request->set_service_workers_mode(m_service_workers_mode);
    new_request->set_initiator(m_initiator);
    new_request->set_destination(m_destination);
    new_request->set_original_destination(m_original_destination);
    new_request->set_redirect_chain(m_redirect_chain);
    new_request->set_priority(m_priority);
    new_request->set_origin(m_origin);
    new_request->set_policy_container(m_policy_container);
    new_request->set_referrer(m_referrer);
    new_request->set_referrer_policy(m_referrer_policy);
    new_request->set_mode(m_mode);
    new_request->set_use_cors_preflight(m_use_cors_preflight);
    new_request->set_credentials_mode(m_credentials_mode);
    new_request->set_use_url_credentials(m_use_url_credentials);
    new_request->set_authentication(m_authentication);
    new_request->set_prompts_for_credentials(m_prompts_for_credentials);
    new_request->set_cache_mode(m_cache_mode);
    new_request->set_redirect_mode(m_redirect_mode);
    new_request->set_integrity_metadata(m_integrity_metadata);
    new_request->set_cryptographic_nonce_metadata(m_cryptographic_nonce_metadata);
    new_request->set_parser_metadata(m_parser_metadata);
    new_request->set_reload_navigation(m_reload_navigation);
    new_request->m_reloaded_document_same_site_status = m_reloaded_document_same_site_status;
    new_request->m_uses_top_level_navigation_state = m_uses_top_level_navigation_state;
    new_request->set_history_navigation(m_history_navigation);
    new_request->set_user_activation(m_user_activation);
    new_request->set_text_directive_user_activation(m_text_directive_user_activation);
    new_request->set_browsing_context_group_has_multiple_contexts(m_browsing_context_group_has_multiple_contexts);
    new_request->set_user_agent_initiated(m_user_agent_initiated);
    new_request->set_form_submission(m_form_submission);
    new_request->set_render_blocking(m_render_blocking);
    new_request->set_url_list(m_url_list);
    new_request->set_redirect_count(m_redirect_count);
    new_request->set_redirected_by_extension(m_redirected_by_extension);
    new_request->set_response_tainting(m_response_tainting);
    new_request->set_prevent_no_cache_cache_control_header_modification(m_prevent_no_cache_cache_control_header_modification);
    new_request->set_done(m_done);
    new_request->set_timing_allow_failed(m_timing_allow_failed);
    new_request->m_navigation_timing_allow_values_list = m_navigation_timing_allow_values_list;

    // 2. If request’s body is non-null, set newRequest’s body to the result of cloning request’s body.
    // AD-HOC: A request's body has no stream; whatever holds its stream tees that stream itself.
    new_request->set_body(m_body);

    // 3. Return newRequest.
    return new_request;
}

// https://fetch.spec.whatwg.org/#append-to-a-requests-navigation-timing-allow-values-list
void Request::append_to_navigation_timing_allow_values_list(Response const& response)
{
    // 1. Assert: request is a navigation request.
    VERIFY(is_navigation_request());

    // 2. Let taoValues be the result of getting, decoding, and splitting `Timing-Allow-Origin` from response's header list.
    auto tao_values = response.header_list()->get_decode_and_split("Timing-Allow-Origin"sv);

    // 3. If taoValues is null, then set taoValues to « ».
    if (!tao_values.has_value())
        tao_values = Vector<String> {};

    // 4. Append taoValues to request's navigation timing allow values list.
    m_navigation_timing_allow_values_list.append(tao_values.release_value());
}

// https://fetch.spec.whatwg.org/#concept-request-add-range-header
void Request::add_range_header(u64 first, Optional<u64> const& last)
{
    // To add a range header to a request request, with an integer first, and an optional integer last, run these steps:

    // 1. Assert: last is not given, or first is less than or equal to last.
    VERIFY(!last.has_value() || first <= last.value());

    // 2. Let rangeValue be `bytes=`.
    // 3. Serialize and isomorphic encode first, and append the result to rangeValue.
    // 4. Append 0x2D (-) to rangeValue.
    // 5. If last is given, then serialize and isomorphic encode it, and append the result to rangeValue.
    auto range_value = last.has_value()
        ? ByteString::formatted("bytes={}-{}", first, *last)
        : ByteString::formatted("bytes={}-", first);

    // 6. Append (`Range`, rangeValue) to request’s header list.
    m_header_list->append({ "Range"sv, move(range_value) });
}

// https://fetch.spec.whatwg.org/#append-a-request-origin-header
void Request::add_origin_header()
{
    // 1. Let serializedOrigin be the result of byte-serializing a request origin with request.
    auto serialized_origin = byte_serialize_origin();

    // 2. If request’s response tainting is "cors" or request’s mode is "websocket", then append (`Origin`, serializedOrigin) to request’s header list.
    if (m_response_tainting == ResponseTainting::CORS || m_mode == Mode::WebSocket) {
        m_header_list->append({ "Origin"sv, move(serialized_origin) });
    }
    // 3. Otherwise, if request’s method is neither `GET` nor `HEAD`, then:
    else if (!m_method.is_one_of("GET"sv, "HEAD"sv)) {
        // 1. If request’s mode is not "cors", then switch on request’s referrer policy:
        if (m_mode != Mode::CORS) {
            switch (m_referrer_policy) {
            // -> "no-referrer"
            case ReferrerPolicy::ReferrerPolicy::NoReferrer:
                // Set serializedOrigin to `null`.
                serialized_origin = "null"sv;
                break;
            // -> "no-referrer-when-downgrade"
            // -> "strict-origin"
            // -> "strict-origin-when-cross-origin"
            case ReferrerPolicy::ReferrerPolicy::NoReferrerWhenDowngrade:
            case ReferrerPolicy::ReferrerPolicy::StrictOrigin:
            case ReferrerPolicy::ReferrerPolicy::StrictOriginWhenCrossOrigin:
                // If request’s origin is a tuple origin, its scheme is "https", and request’s current URL’s scheme is
                // not "https", then set serializedOrigin to `null`.
                if (m_origin.has<URL::Origin>() && !m_origin.get<URL::Origin>().is_opaque() && m_origin.get<URL::Origin>().scheme() == "https"sv && current_url().scheme() != "https"sv)
                    serialized_origin = "null"sv;
                break;
            // -> "same-origin"
            case ReferrerPolicy::ReferrerPolicy::SameOrigin:
                // If request’s origin is not same origin with request’s current URL’s origin, then set serializedOrigin
                // to `null`.
                if (m_origin.has<URL::Origin>() && !m_origin.get<URL::Origin>().is_same_origin(current_url().origin()))
                    serialized_origin = "null"sv;
                break;
            // -> Otherwise
            default:
                // Do nothing.
                break;
            }
        }

        // 2. Append (`Origin`, serializedOrigin) to request’s header list.
        m_header_list->append({ "Origin"sv, move(serialized_origin) });
    }
}

// https://fetch.spec.whatwg.org/#cross-origin-embedder-policy-allows-credentials
bool Request::cross_origin_embedder_policy_allows_credentials() const
{
    // 1. Assert: request’s origin is not "client".
    if (auto const* origin = m_origin.get_pointer<Origin>())
        VERIFY(*origin != Origin::Client);

    // 2. If request’s mode is not "no-cors", then return true.
    if (m_mode != Mode::NoCORS)
        return true;

    // 3. If request’s client is null, then return true.
    if (!m_client.has_value())
        return true;

    // 4. If request’s client’s policy container’s embedder policy’s value is not "credentialless", then return true.
    if (m_policy_container.has<NonnullRefPtr<HTML::PolicyContainer const>>() && m_policy_container.get<NonnullRefPtr<HTML::PolicyContainer const>>()->embedder_policy.value != HTML::EmbedderPolicyValue::Credentialless)
        return true;

    // 5. If request’s origin is same origin with request’s current URL’s origin and request’s redirect-taint is
    //    "same-origin", then return true.
    // 6. Return false.
    auto const* request_origin = m_origin.get_pointer<URL::Origin>();
    if (request_origin == nullptr)
        return false;

    return request_origin->is_same_origin(current_url().origin()) && redirect_taint() == RedirectTaint::SameOrigin;
}

StringView request_destination_to_string(Request::Destination destination)
{
    switch (destination) {
    case Request::Destination::Audio:
        return "audio"sv;
    case Request::Destination::AudioWorklet:
        return "audioworklet"sv;
    case Request::Destination::Document:
        return "document"sv;
    case Request::Destination::Embed:
        return "embed"sv;
    case Request::Destination::Font:
        return "font"sv;
    case Request::Destination::Frame:
        return "frame"sv;
    case Request::Destination::IFrame:
        return "iframe"sv;
    case Request::Destination::Image:
        return "image"sv;
    case Request::Destination::JSON:
        return "json"sv;
    case Request::Destination::Manifest:
        return "manifest"sv;
    case Request::Destination::Object:
        return "object"sv;
    case Request::Destination::PaintWorklet:
        return "paintworklet"sv;
    case Request::Destination::Report:
        return "report"sv;
    case Request::Destination::Script:
        return "script"sv;
    case Request::Destination::ServiceWorker:
        return "serviceworker"sv;
    case Request::Destination::SharedWorker:
        return "sharedworker"sv;
    case Request::Destination::Style:
        return "style"sv;
    case Request::Destination::Text:
        return "text"sv;
    case Request::Destination::Track:
        return "track"sv;
    case Request::Destination::Video:
        return "video"sv;
    case Request::Destination::WebIdentity:
        return "webidentity"sv;
    case Request::Destination::Worker:
        return "worker"sv;
    case Request::Destination::XSLT:
        return "xslt"sv;
    }
    VERIFY_NOT_REACHED();
}

static Optional<Request::Destination> translate_potential_destination_impl(auto potential_destination)
{
    // 1. If potentialDestination is "fetch", then return the empty string.
    if (potential_destination == "fetch"sv)
        return {};

    // 2. Assert: potentialDestination is a destination.
    // 3. Return potentialDestination.
    if (potential_destination == "audio"sv)
        return Request::Destination::Audio;
    if (potential_destination == "audioworklet"sv)
        return Request::Destination::AudioWorklet;
    if (potential_destination == "document"sv)
        return Request::Destination::Document;
    if (potential_destination == "embed"sv)
        return Request::Destination::Embed;
    if (potential_destination == "font"sv)
        return Request::Destination::Font;
    if (potential_destination == "frame"sv)
        return Request::Destination::Frame;
    if (potential_destination == "iframe"sv)
        return Request::Destination::IFrame;
    if (potential_destination == "image"sv)
        return Request::Destination::Image;
    if (potential_destination == "json"sv)
        return Request::Destination::JSON;
    if (potential_destination == "manifest"sv)
        return Request::Destination::Manifest;
    if (potential_destination == "object"sv)
        return Request::Destination::Object;
    if (potential_destination == "paintworklet"sv)
        return Request::Destination::PaintWorklet;
    if (potential_destination == "report"sv)
        return Request::Destination::Report;
    if (potential_destination == "script"sv)
        return Request::Destination::Script;
    if (potential_destination == "serviceworker"sv)
        return Request::Destination::ServiceWorker;
    if (potential_destination == "sharedworker"sv)
        return Request::Destination::SharedWorker;
    if (potential_destination == "style"sv)
        return Request::Destination::Style;
    if (potential_destination == "text"sv)
        return Request::Destination::Text;
    if (potential_destination == "track"sv)
        return Request::Destination::Track;
    if (potential_destination == "video"sv)
        return Request::Destination::Video;
    if (potential_destination == "webidentity"sv)
        return Request::Destination::WebIdentity;
    if (potential_destination == "worker"sv)
        return Request::Destination::Worker;
    if (potential_destination == "xslt"sv)
        return Request::Destination::XSLT;
    VERIFY_NOT_REACHED();
}

// https://fetch.spec.whatwg.org/#concept-potential-destination-translate
Optional<Request::Destination> translate_potential_destination(Utf16View potential_destination)
{
    return translate_potential_destination_impl(potential_destination);
}

// https://fetch.spec.whatwg.org/#request-destination-script-like
bool destination_is_script_like(Request::Destination destination)
{
    // A request’s destination is script-like if it is "audioworklet", "paintworklet", "script", "serviceworker",
    // "sharedworker", or "worker".
    return first_is_one_of(destination,
        Request::Destination::AudioWorklet,
        Request::Destination::PaintWorklet,
        Request::Destination::Script,
        Request::Destination::ServiceWorker,
        Request::Destination::SharedWorker,
        Request::Destination::Worker);
}

StringView request_mode_to_string(Request::Mode mode)
{
    switch (mode) {
    case Request::Mode::SameOrigin:
        return "same-origin"sv;
    case Request::Mode::CORS:
        return "cors"sv;
    case Request::Mode::NoCORS:
        return "no-cors"sv;
    case Request::Mode::Navigate:
        return "navigate"sv;
    case Request::Mode::WebSocket:
        return "websocket"sv;
    }
    VERIFY_NOT_REACHED();
}

Utf16FlyString initiator_type_to_string(Request::InitiatorType initiator_type)
{
    switch (initiator_type) {
    case Request::InitiatorType::Audio:
        return "audio"_utf16_fly_string;
    case Request::InitiatorType::Beacon:
        return "beacon"_utf16_fly_string;
    case Request::InitiatorType::Body:
        return "body"_utf16_fly_string;
    case Request::InitiatorType::CSS:
        return "css"_utf16_fly_string;
    case Request::InitiatorType::EarlyHint:
        return "early-hints"_utf16_fly_string;
    case Request::InitiatorType::Embed:
        return "embed"_utf16_fly_string;
    case Request::InitiatorType::Fetch:
        return "fetch"_utf16_fly_string;
    case Request::InitiatorType::Font:
        return "font"_utf16_fly_string;
    case Request::InitiatorType::Frame:
        return "frame"_utf16_fly_string;
    case Request::InitiatorType::IFrame:
        return "iframe"_utf16_fly_string;
    case Request::InitiatorType::Image:
        return "image"_utf16_fly_string;
    case Request::InitiatorType::IMG:
        return "img"_utf16_fly_string;
    case Request::InitiatorType::Input:
        return "input"_utf16_fly_string;
    case Request::InitiatorType::Link:
        return "link"_utf16_fly_string;
    case Request::InitiatorType::Object:
        return "object"_utf16_fly_string;
    case Request::InitiatorType::Ping:
        return "ping"_utf16_fly_string;
    case Request::InitiatorType::Script:
        return "script"_utf16_fly_string;
    case Request::InitiatorType::Track:
        return "track"_utf16_fly_string;
    case Request::InitiatorType::Video:
        return "video"_utf16_fly_string;
    case Request::InitiatorType::XMLHttpRequest:
        return "xmlhttprequest"_utf16_fly_string;
    case Request::InitiatorType::Other:
        return "other"_utf16_fly_string;
    }
    VERIFY_NOT_REACHED();
}

static bool equals_ignoring_ascii_case(Utf16View string, StringView ascii_string)
{
    if (string.length_in_code_units() != ascii_string.length())
        return false;

    for (size_t i = 0; i < string.length_in_code_units(); ++i) {
        if (AK::to_ascii_lowercase(string.code_unit_at(i)) != AK::to_ascii_lowercase(ascii_string[i]))
            return false;
    }

    return true;
}

Optional<Request::Priority> request_priority_from_string(Utf16View string)
{
    if (equals_ignoring_ascii_case(string, "high"sv))
        return Request::Priority::High;
    if (equals_ignoring_ascii_case(string, "low"sv))
        return Request::Priority::Low;
    if (equals_ignoring_ascii_case(string, "auto"sv))
        return Request::Priority::Auto;
    return {};
}

Optional<Request::Priority> request_priority_from_string(Utf16String const& string)
{
    return request_priority_from_string(string.utf16_view());
}

bool web_fetch_request_done(Request* request)
{
    return request->done();
}

void web_fetch_request_set_header(Request* request, ReadonlyBytes name, ReadonlyBytes value)
{
    request->header_list()->set({ ByteString { name }, ByteString { value } });
}

void web_fetch_request_delete_header(Request* request, ReadonlyBytes name)
{
    request->header_list()->delete_(StringView { name });
}

void web_fetch_request_set_service_workers_mode(Request* request, u8 service_workers_mode)
{
    request->set_service_workers_mode(static_cast<Request::ServiceWorkersMode>(service_workers_mode));
}

void web_fetch_request_set_cache_mode(Request* request, HTTP::CacheMode cache_mode)
{
    request->set_cache_mode(cache_mode);
}

void web_fetch_request_ref(Request* request)
{
    request->ref();
}

void web_fetch_request_unref(Request* request)
{
    request->unref();
}

}
