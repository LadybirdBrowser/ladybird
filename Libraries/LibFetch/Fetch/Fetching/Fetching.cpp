/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2025, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2025, Kenneth Myhra <kennethmyhra@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <AK/Mutex.h>
#include <AK/Random.h>
#include <AK/kmalloc.h>
#include <LibFetch/ContentSecurityPolicy/FetchIntegration.h>
#include <LibFetch/ContentSecurityPolicy/RequestViolation.h>
#include <LibFetch/Fetch/Engine/FetchBodyDeliveryGate.h>
#include <LibFetch/Fetch/Engine/FetchByteChannel.h>
#include <LibFetch/Fetch/Engine/FetchExecutor.h>
#include <LibFetch/Fetch/Engine/NetworkTransportHandle.h>
#include <LibFetch/Fetch/Engine/WholeBodyRead.h>
#include <LibFetch/Fetch/Engine/WholeBodyTransport.h>
#include <LibFetch/Fetch/Fetching/Checks.h>
#include <LibFetch/Fetch/Fetching/EngineFetching.h>
#include <LibFetch/Fetch/Fetching/NetworkBodyPump.h>
#include <LibFetch/Fetch/Fetching/NetworkObserverHooks.h>
#include <LibFetch/Fetch/Fetching/PendingResponse.h>
#include <LibFetch/Fetch/Fetching/RefCountedFlag.h>
#include <LibFetch/Fetch/Infrastructure/FetchParams.h>
#include <LibFetch/Fetch/Infrastructure/FetchTimingInfo.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/CORS.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibFetch/Fetch/Infrastructure/MimeTypeBlocking.h>
#include <LibFetch/Fetch/Infrastructure/NetworkPartitionKey.h>
#include <LibFetch/Fetch/Infrastructure/NoSniffBlocking.h>
#include <LibFetch/Fetch/Infrastructure/PortBlocking.h>
#include <LibFetch/Fetch/Infrastructure/PreflightCache.h>
#include <LibFetch/Loader/ContentBlocker.h>
#include <LibFetch/Loader/LoaderConfig.h>
#include <LibFetch/MixedContent/AbstractOperations.h>
#include <LibFetch/ReferrerPolicy/AbstractOperations.h>
#include <LibFetch/RustFFI.h>
#include <LibFetch/RustInterop.h>
#include <LibFetch/SRI/IntegrityPolicy.h>
#include <LibFetch/UpgradeInsecureRequests/AbstractOperations.h>
#include <LibHTTP/Authentication.h>
#include <LibHTTP/Cache/Utilities.h>
#include <LibHTTP/Method.h>
#include <LibRequests/Request.h>
#include <LibRequests/RequestTimingInfo.h>
#include <LibTextCodec/Encoder.h>
#include <LibURL/ExtensionScheme.h>
#include <LibWebCommon/Fetch/Infrastructure/DataURL.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/MIME.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/Statuses.h>
#include <LibWebCommon/Fetch/Infrastructure/URL.h>
#include <LibWebCommon/FileAPI/BlobURLStore.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebCommon/HighResolutionTime/Clocks.h>
#include <LibWebCommon/Loader/UserAgent.h>
#include <LibWebCommon/SecureContexts/AbstractOperations.h>

// NB: The HTTP memory cache drops the response bodies it took over with this.
void Web::Fetch::RustFFI::fetch_immutable_bytes_destroy(void* bytes)
{
    delete static_cast<Core::ImmutableBytes*>(bytes);
}

namespace Web::Fetch::Fetching {

static Atomic<bool, AK::MemoryOrder::memory_order_relaxed> g_http_memory_cache_enabled { false };

// In test mode, RequestServer's disk cache stores only the responses to requests that ask for it with a header, which a
// page cannot add to a navigation request. Tests can have every navigation request ask for it.
static bool g_disk_cache_enabled_for_navigations_for_testing = false;

#define TRY_OR_IGNORE(expression)                                                                    \
    ({                                                                                               \
        auto&& _temporary_result = (expression);                                                     \
        if (_temporary_result.is_error())                                                            \
            return;                                                                                  \
        static_assert(!::AK::Detail::IsLvalueReference<decltype(_temporary_result.release_value())>, \
            "Do not return a reference from a fallible expression");                                 \
        _temporary_result.release_value();                                                           \
    })

static void append_header_from_ffi(void* header_list, ReadonlyBytes name, ReadonlyBytes value)
{
    static_cast<HTTP::HeaderList*>(header_list)->append_with_normalized_name({ ByteString { name }, ByteString { value } });
}

// https://fetch.spec.whatwg.org/#determine-the-http-cache-partition
Optional<Utf16String> determine_the_http_cache_partition(Infrastructure::Request const& request)
{
    // 1. Let key be the result of determining the network partition key given request.
    auto key = Infrastructure::determine_the_network_partition_key(request);

    // 2. If key is null, then return null.
    if (!key.has_value())
        return {};

    // 3. Return the unique HTTP cache associated with key. [HTTP-CACHING]
    // NB: We partition this cache like RequestServer's disk cache, which a request from a document with an opaque
    //     origin does not use.
    return key->disk_cache_partition();
}

// The URLs whose responses the memory cache neither serves nor stores, as the embedder set them.
struct URLsThatBypassHTTPMemoryCache {
    AK_ALLOC_WITH_KMALLOC;

    Mutex mutex;
    Atomic<bool> has_urls { false };
    RefPtr<URLSet const> urls;
};

static URLsThatBypassHTTPMemoryCache& urls_that_bypass_http_memory_cache()
{
    // NB: The agents of every thread ask.
    static URLsThatBypassHTTPMemoryCache& bypass = *new URLsThatBypassHTTPMemoryCache;
    return bypass;
}

static bool bypasses_http_memory_cache(URL::URL const& url)
{
    auto& bypass = urls_that_bypass_http_memory_cache();
    if (!bypass.has_urls.load(AK::MemoryOrder::memory_order_acquire))
        return false;
    RefPtr<URLSet const> urls;
    {
        MutexLocker locker(bypass.mutex);
        urls = bypass.urls;
    }
    return urls && urls->contains(url);
}

void set_urls_that_bypass_http_memory_cache(RefPtr<URLSet const> urls)
{
    auto& bypass = urls_that_bypass_http_memory_cache();
    MutexLocker locker(bypass.mutex);
    bypass.has_urls.store(urls, AK::MemoryOrder::memory_order_release);
    bypass.urls = move(urls);
}

// The URLs whose responses a CORS request of the origin reads as if they were of its own origin, as the embedder set them.
struct URLsReadableByOrigin {
    AK_ALLOC_WITH_KMALLOC;

    Mutex mutex;
    Atomic<bool> has_urls { false };
    Optional<URL::Origin> origin;
    RefPtr<URLSet const> urls;
};

static URLsReadableByOrigin& urls_readable_by_origin()
{
    // NB: The agents of every thread ask.
    static URLsReadableByOrigin& readable = *new URLsReadableByOrigin;
    return readable;
}

static bool origin_may_read_url(URL::Origin const& origin, URL::URL const& url)
{
    auto& readable = urls_readable_by_origin();
    if (!readable.has_urls.load(AK::MemoryOrder::memory_order_acquire))
        return false;
    RefPtr<URLSet const> urls;
    {
        MutexLocker locker(readable.mutex);
        if (!readable.origin.has_value() || !readable.origin->is_same_origin(origin))
            return false;
        urls = readable.urls;
    }
    return urls && urls->contains(url);
}

// Whether the request, in "cors" or "same-origin" mode and with "basic" response tainting, reads the response of the
// HTTP(S) URL as one of the origin's own, as the embedder lets the origin.
static bool request_reads_url_as_of_origin(Infrastructure::Request const& request, URL::Origin const& origin, URL::URL const& url)
{
    return (request.mode() == Infrastructure::Request::Mode::CORS || request.mode() == Infrastructure::Request::Mode::SameOrigin)
        && request.response_tainting() == Infrastructure::Request::ResponseTainting::Basic
        && Infrastructure::is_http_or_https_scheme(url.scheme())
        && origin_may_read_url(origin, url);
}

void set_urls_readable_by_origin(URL::Origin const& origin, RefPtr<URLSet const> urls)
{
    auto& readable = urls_readable_by_origin();
    MutexLocker locker(readable.mutex);
    readable.has_urls.store(urls, AK::MemoryOrder::memory_order_release);
    readable.origin = origin;
    readable.urls = move(urls);
}

static RefPtr<Infrastructure::Response> select_response_from_cache(Utf16String const& http_cache, Infrastructure::Request const& request)
{
    if (!g_http_memory_cache_enabled)
        return {};
    if (bypasses_http_memory_cache(request.current_url()))
        return {};

    // NB: A navigation's response comes from RequestServer, so that the UI process can take it from there. The UI
    //     process refuses a response with a URL of the network that this process reports with a body of its own.
    if (request.mode() == Infrastructure::Request::Mode::Navigate)
        return {};

    auto response = Infrastructure::Response::create();
    auto url = request.current_url().serialize(URL::ExcludeFragment::Yes);
    RustFFI::FfiStoredResponse cache_entry {};
    if (!RustFFI::fetch_http_cache_open_entry(http_cache.raw_identity(), url.bytes(), request.method().bytes(), lend_to_ffi(request.header_list()).span(), to_underlying(request.cache_mode()), &cache_entry, response->header_list().ptr(), append_header_from_ffi))
        return {};

    response->url_list().append(request.current_url());
    response->set_method(request.method());

    response->set_status(cache_entry.status_code);
    response->set_status_message(ByteString { cache_entry.reason_phrase });

    response->set_body(Infrastructure::ResponseBody::from_bytes(*static_cast<Core::ImmutableBytes const*>(cache_entry.body)));

    return response;
}

static RustFFI::HttpCachePartition* store_response_in_cache(Utf16String const& http_cache, Infrastructure::Request const& request, Infrastructure::Response const& response)
{
    if (!g_http_memory_cache_enabled)
        return nullptr;
    if (request.cache_mode() == HTTP::CacheMode::NoStore)
        return nullptr;
    if (bypasses_http_memory_cache(request.current_url()))
        return nullptr;

    auto url = request.current_url().serialize(URL::ExcludeFragment::Yes);
    return RustFFI::fetch_http_cache_create_entry(http_cache.raw_identity(), url.bytes(), request.method().bytes(), lend_to_ffi(request.header_list()).span(), request.request_time().nanoseconds_since_epoch(), response.status(), response.status_message().bytes(), lend_to_ffi(response.header_list()).span());
}

static void invalidate_stored_responses(Utf16String const& http_cache, URL::URL const& url)
{
    auto serialized_url = url.serialize(URL::ExcludeFragment::Yes);
    RustFFI::fetch_http_cache_invalidate(http_cache.raw_identity(), serialized_url.bytes());
}

static ContentSecurityPolicy::ViolationReporter engine_violation_reporter(Engine::FetchEngineRecord& engine_record, NonnullRefPtr<Infrastructure::Request> request)
{
    return [&engine_record, request](NonnullRefPtr<ContentSecurityPolicy::Policy const> policy) {
        engine_record.report_violation(ContentSecurityPolicy::violation_of_request(request, move(policy)));
    };
}

// https://w3c.github.io/FileAPI/#slice-blob
// NB: The bytes the slice of a blob with these bytes would refer to, given start and end.
static ReadonlyBytes slice_blob_bytes(ReadonlyBytes bytes, i64 start, i64 end)
{
    // NB: Start and end are never null here, and only the slice's bytes are used, so steps 2.a, 3.a, 4, 6.b and 6.c do
    //     not apply.

    // 1. Let originalSize be blob’s size.
    auto original_size = static_cast<i64>(bytes.size());

    // 2. The start parameter, if non-null, is a value for the start point of a slice blob call, and must be treated
    //    as a byte-order position, with the zeroth position representing the first byte. User agents must normalize
    //    start according to the following:
    //    b. If start is negative, let relativeStart be max((originalSize + start), 0).
    //    c. Otherwise, let relativeStart be min(start, originalSize).
    auto relative_start = start < 0 ? max(original_size + start, 0) : min(start, original_size);

    // 3. The end parameter, if non-null. is a value for the end point of a slice blob call. User agents must
    //    normalize end according to the following:
    //    b. If end is negative, let relativeEnd be max((originalSize + end), 0).
    //    c. Otherwise, let relativeEnd be min(end, originalSize).
    auto relative_end = end < 0 ? max(original_size + end, 0) : min(end, original_size);

    // 5. Let span be max((relativeEnd - relativeStart), 0).
    auto span = max(relative_end - relative_start, 0);

    // 6. Return a new Blob object S with the following characteristics:
    //    a. S refers to span consecutive bytes from blob’s associated byte sequence, beginning with the byte at
    //       byte-order position relativeStart.
    return bytes.slice(static_cast<size_t>(relative_start), static_cast<size_t>(span));
}

static bool is_request_from_an_svg_image(Infrastructure::Request const& request)
{
    auto const& client = request.client_snapshot();
    return client && client->is_window_of_a_decoded_svg_image == Infrastructure::ClientContext::IsWindowOfADecodedSVGImage::Yes;
}

// https://fetch.spec.whatwg.org/#concept-main-fetch
Optional<String> host_to_match_against_known_hsts_hosts(URL::URL const& url)
{
    // 10. Set request’s current URL’s scheme to "https" if all of the following conditions are true:
    if (
        // - request’s current URL’s scheme is "http"
        url.scheme() == "http"sv
        // - request’s current URL’s host is a domain
        && url.host().has_value() && url.host()->is_domain()
        // - request's current URL's host's public suffix is not "localhost" or "localhost."
        && !url.host()->is_loopback_or_localhost()
        // - Matching request’s current URL’s host per Known HSTS Host Domain Name Matching results in either a
        //   superdomain match with an asserted includeSubDomains directive or a congruent match (with or without an
        //   asserted includeSubDomains directive) [HSTS]
        // FIXME: or DNS resolution for the request finds a matching HTTPS RR per section 9.5 of [SVCB].
    ) {
        return url.host()->get<String>();
    }
    return {};
}

void upgrade_request_to_https(Infrastructure::Request& request)
{
    request.current_url().set_scheme("https"sv);
}

static bool is_part_of_the_browser(Infrastructure::Request const& request)
{
    auto const& client = request.client_snapshot();
    return client && client->is_part_of_the_browser == Infrastructure::ClientContext::IsPartOfTheBrowser::Yes;
}

static bool can_load_bundled_resources(Infrastructure::Request const& request)
{
    if (is_part_of_the_browser(request))
        return true;

    auto const* origin = request.origin().get_pointer<URL::Origin>();
    if (!origin)
        return false;
    // The directory listings of local files show bundled icons.
    return origin->is_file_origin() || (!origin->is_opaque() && origin->scheme() == "resource"sv);
}

static Optional<String> initiator_type_for_devtools(Optional<Infrastructure::Request::InitiatorType> const& initiator_type)
{
    return initiator_type.map([](auto initiator_type) {
        return MUST(Infrastructure::initiator_type_to_string(initiator_type).view().to_utf8());
    });
}

static Core::ImmutableBytes body_for_devtools(Infrastructure::Request const& request)
{
    if (auto const* body = request.body().get_pointer<Infrastructure::FetchBody>(); body && body->source().has_value())
        return *body->source();
    return {};
}

static Engine::Event::TransportActivity::RequestStarted network_request_started(Engine::NetworkLoadRequest const& load_request, Infrastructure::Request const& request)
{
    return {
        .url = load_request.url().value(),
        .method = load_request.method(),
        .headers = load_request.headers().headers(),
        .body = body_for_devtools(request),
        .initiator_type = initiator_type_for_devtools(load_request.initiator_type()),
        .referrer_policy = load_request.referrer_policy(),
        .is_navigation_request = load_request.is_navigation_request(),
        .priority = load_request.priority(),
    };
}

// DevTools shows the requests that never reach the network too, with what blocked them.
static void report_if_blocked(Infrastructure::FetchParams const& fetch_params, Infrastructure::Response const& response)
{
    auto blocked_reason = response.blocked_reason();
    if (!blocked_reason.has_value())
        return;
    auto const& request = *fetch_params.request();
    auto& engine_record = *fetch_params.engine_record();
    auto transport_id = Engine::NetworkTransportHandle::allocate_id();
    engine_record.report_network_activity({}, transport_id, Engine::Event::TransportActivity::RequestStarted {
                                                                .url = request.current_url(),
                                                                .method = request.method(),
                                                                .headers = request.header_list()->headers(),
                                                                .body = body_for_devtools(request),
                                                                .initiator_type = initiator_type_for_devtools(request.initiator_type()),
                                                                .referrer_policy = request.referrer_policy(),
                                                                .is_navigation_request = request.is_navigation_request(),
                                                                .priority = request.priority(),
                                                            });
    engine_record.report_network_activity({}, transport_id, Engine::Event::TransportActivity::RequestFinished { .total_size = 0, .timing_info = {}, .network_error = blocked_reason });
}

// https://fetch.spec.whatwg.org/#concept-main-fetch
static NonnullRefPtr<PendingResponse> get_response(Infrastructure::FetchParams const& fetch_params)
{
    dbgln_if(WEB_FETCH_DEBUG, "Fetch: Running 'main fetch' get_response() function");
    auto request = fetch_params.request();
    auto const* origin = request->origin().get_pointer<URL::Origin>();

    // -> fetchParams’s preloaded response candidate is not null
    if (!fetch_params.preloaded_response_candidate().has<Empty>()) {
        // 1. Wait until fetchParams's preloaded response candidate is not "pending".
        if (fetch_params.preloaded_response_candidate().has<Infrastructure::FetchParams::PreloadedResponseCandidatePendingTag>()) {
            auto pending_preloaded_response = PendingResponse::create(fetch_params);
            auto& engine_record = *fetch_params.engine_record();

            // AD-HOC: A fetch stopped, aborted or terminated does not wait for a preloaded response, which Fetch's wait
            //         ignores, and main fetch hands nothing over.
            if (engine_record.is_stopped()) {
                engine_record.main_fetch_cannot_hand_over();
                return pending_preloaded_response;
            }

            engine_record.wait_for_preload([fetch_params = NonnullRefPtr { fetch_params }, pending_preloaded_response](RefPtr<Infrastructure::Response> response) {
                if (response) {
                    auto preloaded_response = response.release_nonnull();
                    fetch_params->set_preloaded_response_candidate(preloaded_response);
                    pending_preloaded_response->resolve(move(preloaded_response));
                    return;
                }

                // AD-HOC: A cancelled preload gives no response, and main fetch fetches as if it had found no preloaded
                //         resource. It does so in a task of its own, so a stop that comes with the cancellation, as a
                //         document's abort stops a preload and its consumer, starts no request.
                fetch_params->set_preloaded_response_candidate(Empty {});
                fetch_params->engine_record()->defer([fetch_params, pending_preloaded_response] {
                    auto& engine_record = *fetch_params->engine_record();
                    if (engine_record.is_stopped()) {
                        engine_record.main_fetch_cannot_hand_over();
                        return;
                    }
                    get_response(*fetch_params)->when_loaded([pending_preloaded_response](NonnullRefPtr<Infrastructure::Response> response) {
                        pending_preloaded_response->resolve(move(response));
                    });
                });
            });
            return pending_preloaded_response;
        }

        // 2. Assert: fetchParams’s preloaded response candidate is a response.
        VERIFY(fetch_params.preloaded_response_candidate().has<NonnullRefPtr<Infrastructure::Response>>());

        // 3. Return fetchParams’s preloaded response candidate.
        return PendingResponse::create(fetch_params, fetch_params.preloaded_response_candidate().get<NonnullRefPtr<Infrastructure::Response>>());
    }

    // AD-HOC: The content blocker strips query parameters before URL permission checks. Fetch has no such step.
    remove_blocked_query_parameters(fetch_params);

    // -> request’s current URL’s origin is same origin with request’s origin, and request’s response tainting is "basic"
    // -> request’s current URL’s scheme is "data"
    // -> request’s mode is "navigate" or "websocket"
    // AD-HOC: Treat file:// font loads from file:// pages as same-origin.
    //         Fonts require CORS mode per spec, but file:// origins are opaque in our implementation,
    //         so the standard same-origin check always fails. Other browsers (Chromium, WebKit, Firefox)
    //         all allow loading fonts from file:// URLs on file:// pages.
    auto is_file_to_file_font_load = origin && origin->is_file_origin()
        && request->current_url().scheme() == "file"sv
        && request->destination() == Infrastructure::Request::Destination::Font;

    // AD-HOC: A bundled resource is same origin to the browser's own pages.
    auto is_bundled_resource_load = request->current_url().scheme() == "resource"sv && is_part_of_the_browser(request);

    // AD-HOC: The embedder may let an origin read the responses of some HTTP(S) URLs of other origins, as if they were its
    //         own, without CORS, also in "same-origin" mode. Each redirect is checked again, and once one leaves those
    //         URLs, the request stays a CORS request, or fails in "same-origin" mode.
    auto origin_may_read_current_url = origin && request_reads_url_as_of_origin(*request, *origin, request->current_url());

    if (
        (origin && request->current_url().origin().is_same_origin(*origin) && request->response_tainting() == Infrastructure::Request::ResponseTainting::Basic)
        || origin_may_read_current_url
        || is_file_to_file_font_load
        || is_bundled_resource_load
        || request->current_url().scheme() == "data"sv
        || (request->mode() == Infrastructure::Request::Mode::Navigate || request->mode() == Infrastructure::Request::Mode::WebSocket)) {
        // 1. Set request’s response tainting to "basic".
        request->set_response_tainting(Infrastructure::Request::ResponseTainting::Basic);

        // 2. Return the result of running scheme fetch given fetchParams.
        return scheme_fetch(fetch_params);

        // NOTE: HTML assigns any documents and workers created from URLs whose scheme is "data" a unique
        //       opaque origin. Service workers can only be created from URLs whose scheme is an HTTP(S) scheme.
    }

    // -> request’s mode is "same-origin"
    if (request->mode() == Infrastructure::Request::Mode::SameOrigin) {
        // Return a network error.
        return PendingResponse::create(fetch_params, Infrastructure::Response::network_error("Request with 'same-origin' mode must have same URL and request origin"_string));
    }

    // -> request’s mode is "no-cors"
    if (request->mode() == Infrastructure::Request::Mode::NoCORS) {
        // 1. If request’s redirect mode is not "follow", then return a network error.
        if (request->redirect_mode() != Infrastructure::Request::RedirectMode::Follow)
            return PendingResponse::create(fetch_params, Infrastructure::Response::network_error("Request with 'no-cors' mode must have redirect mode set to 'follow'"_string));

        // 2. Set request’s response tainting to "opaque".
        request->set_response_tainting(Infrastructure::Request::ResponseTainting::Opaque);

        // 3. Return the result of running scheme fetch given fetchParams.
        return scheme_fetch(fetch_params);
    }

    // INTEROP: The Hub process serves the process only those files of a WebExtension that it may load, which for a
    //          process of web pages are those that the extension exposes to web pages. Those files are for web pages to
    //          read, so a CORS request for one is answered as if its response allowed any origin.
    if (request->mode() == Infrastructure::Request::Mode::CORS && URL::is_extension_scheme(request->current_url().scheme())) {
        request->set_response_tainting(Infrastructure::Request::ResponseTainting::CORS);
        return scheme_fetch(fetch_params);
    }

    // -> request’s current URL’s scheme is not an HTTP(S) scheme
    // AD-HOC: Local files load bundled resources too.
    if (!Infrastructure::is_http_or_https_scheme(request->current_url().scheme())
        && !(request->current_url().scheme() == "resource"sv && can_load_bundled_resources(request))) {
        // NOTE: At this point all other request modes have been handled. Ensure we're not lying in the error message :^)
        VERIFY(request->mode() == Infrastructure::Request::Mode::CORS);

        // Return a network error.
        return PendingResponse::create(fetch_params, Infrastructure::Response::network_error("Request with 'cors' mode must have URL with HTTP or HTTPS scheme"_string));
    }

    // -> request’s use-CORS-preflight flag is set
    // -> request’s unsafe-request flag is set and either request’s method is not a CORS-safelisted method or
    //    CORS-unsafe request-header names with request’s header list is not empty
    if (
        request->use_cors_preflight()
        || (request->unsafe_request()
            && (!HTTP::is_cors_safelisted_method(request->method())
                || !Infrastructure::get_cors_unsafe_header_names(request->header_list()).is_empty()))) {
        // 1. Set request’s response tainting to "cors".
        request->set_response_tainting(Infrastructure::Request::ResponseTainting::CORS);

        auto returned_pending_response = PendingResponse::create(fetch_params);

        // 2. Let corsWithPreflightResponse be the result of running HTTP fetch given fetchParams and true.
        auto cors_with_preflight_response = http_fetch(fetch_params, MakeCORSPreflight::Yes);
        cors_with_preflight_response->when_loaded([request, returned_pending_response, preflight_cache = NonnullRefPtr { fetch_params.engine_record()->preflight_cache() }](NonnullRefPtr<Infrastructure::Response> cors_with_preflight_response) {
            dbgln_if(WEB_FETCH_DEBUG, "Fetch: Running 'main fetch' cors_with_preflight_response load callback");
            // 3. If corsWithPreflightResponse is a network error, then clear cache entries using request.
            if (cors_with_preflight_response->is_network_error()) {
                preflight_cache->clear_cache_entries(request);
            }

            // 4. Return corsWithPreflightResponse.
            returned_pending_response->resolve(cors_with_preflight_response);
        });

        return returned_pending_response;
    }

    // -> Otherwise
    //     1. Set request’s response tainting to "cors".
    request->set_response_tainting(Infrastructure::Request::ResponseTainting::CORS);

    //     2. Return the result of running HTTP fetch given fetchParams.
    return http_fetch(fetch_params);
}

// https://fetch.spec.whatwg.org/#concept-main-fetch
// NB: The agent and the engine both run these steps, which prepare main fetch's request until it would run in parallel.
MainFetchPreparation prepare_main_fetch(Infrastructure::FetchParams const& fetch_params, ContentSecurityPolicy::ViolationReporter const& report_violation, Engine::KnownHSTSHostProvider& known_hsts_host_provider)
{
    dbgln_if(WEB_FETCH_DEBUG, "Fetch: Running 'main fetch' with: fetch_params @ {}", &fetch_params);

    // 1. Let request be fetchParams’s request.
    auto request = fetch_params.request();

    // 2. Let response be null.
    RefPtr<Infrastructure::Response> response;

    // 3. If request’s local-URLs-only flag is set and request’s current URL is not local, then set response to a
    //    network error.
    if (request->local_urls_only() && !Infrastructure::is_local_url(request->current_url()))
        response = Infrastructure::Response::network_error("Request with 'local-URLs-only' flag must have a local URL"_string);

    // AD-HOC: An SVG image is processed in a secure mode, where any URL but a data: URL is a network error.
    //         https://svgwg.org/svg2-draft/linking.html#processingURL-fetch
    if (request->current_url().scheme() != "data"sv && is_request_from_an_svg_image(*request))
        response = Infrastructure::Response::network_error("An SVG image may only fetch data: URLs"_string);

    // 4. Run report Content Security Policy violations for request.
    ContentSecurityPolicy::report_content_security_policy_violations_for_request(request, report_violation);

    // 5. Upgrade request to a potentially trustworthy URL, if appropriate.
    UpgradeInsecureRequests::upgrade_request_to_a_potentially_trustworthy_url_if_appropriate(request);

    // 6. Upgrade a mixed content request to a potentially trustworthy URL, if appropriate.
    MixedContent::upgrade_a_mixed_content_request_to_a_potentially_trustworthy_url_if_appropriate(request);

    // 7. If should request be blocked due to a bad port, should fetching request be blocked as mixed content, should
    //    request be blocked by Content Security Policy, or should request be blocked by Integrity Policy Policy
    //    returns blocked, then set response to a network error.
    if (Infrastructure::block_bad_port(request) == Infrastructure::RequestOrResponseBlocking::Blocked)
        response = Infrastructure::Response::blocked_network_error(Requests::NetworkError::BlockedPort);
    else if (MixedContent::should_fetching_request_be_blocked_as_mixed_content(request) == Infrastructure::RequestOrResponseBlocking::Blocked)
        response = Infrastructure::Response::blocked_network_error(Requests::NetworkError::BlockedAsMixedContent);
    else if (ContentSecurityPolicy::should_request_be_blocked_by_content_security_policy(request, report_violation) == ContentSecurityPolicy::Directives::Directive::Result::Blocked)
        response = Infrastructure::Response::blocked_network_error(Requests::NetworkError::BlockedByContentSecurityPolicy);
    else if (SRI::should_request_be_blocked_by_integrity_policy(request) == ContentSecurityPolicy::Directives::Directive::Result::Blocked)
        response = Infrastructure::Response::blocked_network_error(Requests::NetworkError::BlockedByIntegrityPolicy);

    // 8. If request’s referrer policy is the empty string, then set request’s referrer policy to request’s policy
    //    container’s referrer policy.
    if (request->referrer_policy() == ReferrerPolicy::ReferrerPolicy::EmptyString) {
        VERIFY(request->policy_container().has<NonnullRefPtr<HTML::PolicyContainer const>>());
        request->set_referrer_policy(request->policy_container().get<NonnullRefPtr<HTML::PolicyContainer const>>()->referrer_policy);
    }

    // 9. If request’s referrer is not "no-referrer", then set request’s referrer to the result of invoking determine
    //    request’s referrer.
    // NOTE: As stated in Referrer Policy, user agents can provide the end user with options to override request’s
    //       referrer to "no-referrer" or have it expose less sensitive information.
    auto const* referrer = request->referrer().get_pointer<Infrastructure::Request::Referrer>();
    if (!referrer || *referrer != Infrastructure::Request::Referrer::NoReferrer) {
        auto determined_referrer = ReferrerPolicy::determine_requests_referrer(request);
        if (determined_referrer.has_value())
            request->set_referrer(*determined_referrer);
        else
            request->set_referrer(Infrastructure::Request::Referrer::NoReferrer);
    }

    // 10. Set request’s current URL’s scheme to "https" if all of the following conditions are true:
    auto host = host_to_match_against_known_hsts_hosts(request->current_url());
    if (!host.has_value())
        return { move(response), {} };
    if (auto is_known_hsts_host = known_hsts_host_provider.known_answer(*host); is_known_hsts_host.has_value()) {
        if (*is_known_hsts_host)
            upgrade_request_to_https(*request);
        return { move(response), {} };
    }
    return { move(response), host.release_value() };
}

// https://fetch.spec.whatwg.org/#concept-main-fetch
// Main fetch given recursive true continues at step 12.
static NonnullRefPtr<PendingResponse> continue_recursive_main_fetch(Infrastructure::FetchParams const& fetch_params, RefPtr<Infrastructure::Response> response)
{
    // 12. If response is null, then set response to the result of running the steps corresponding to the first
    //     matching statement:
    if (response)
        report_if_blocked(fetch_params, *response);
    auto pending_response = !response
        ? get_response(fetch_params)
        : PendingResponse::create(fetch_params, *response);

    // 13. If recursive is true, then return response.
    return pending_response;
}

// https://fetch.spec.whatwg.org/#concept-main-fetch
// NB: This is main fetch given recursive true, which the engine runs for a redirect it follows.
NonnullRefPtr<PendingResponse> recursive_main_fetch(Infrastructure::FetchParams const& fetch_params, ContentSecurityPolicy::ViolationReporter const& report_violation, Engine::KnownHSTSHostProvider& known_hsts_host_provider)
{
    auto steps = prepare_main_fetch(fetch_params, report_violation, known_hsts_host_provider);
    if (!steps.host_to_look_up.has_value())
        return continue_recursive_main_fetch(fetch_params, move(steps.response));

    NonnullRefPtr engine_record = *fetch_params.engine_record();
    auto returned_pending_response = PendingResponse::create(fetch_params);
    known_hsts_host_provider.look_up(fetch_params, *steps.host_to_look_up, [fetch_params = NonnullRefPtr { fetch_params }, engine_record, response = move(steps.response), returned_pending_response](bool is_known_hsts_host) mutable {
        engine_record->defer([fetch_params = move(fetch_params), engine_record, response = move(response), returned_pending_response, is_known_hsts_host]() mutable {
            if (engine_record->is_stopped()) {
                returned_pending_response->resolve(Infrastructure::Response::network_error("Fetch was stopped while it looked up a Known HSTS Host"_string));
                return;
            }
            if (is_known_hsts_host)
                upgrade_request_to_https(fetch_params->request());
            auto pending_response = continue_recursive_main_fetch(*fetch_params, move(response));
            pending_response->when_loaded([returned_pending_response](NonnullRefPtr<Infrastructure::Response> response) {
                returned_pending_response->resolve(response);
            });
        });
    });
    return returned_pending_response;
}

// https://fetch.spec.whatwg.org/#concept-main-fetch
void run_main_fetch_parallel_steps(Engine::MainFetchInput input, NonnullRefPtr<Engine::FetchEngineRecord> engine_record)
{
    auto fetch_params = move(input.fetch_params);
    auto request = fetch_params->request();
    auto response = move(input.response);
    fetch_params->set_engine_record(move(engine_record));
    if (fetch_params->preloaded_response_candidate().has<Infrastructure::FetchParams::PreloadedResponseCandidatePendingTag>())
        fetch_params->engine_record()->expect_preload_resolution();

    // 12. If response is null, then set response to the result of running the steps corresponding to the first
    //     matching statement:
    auto pending_response = PendingResponse::create(*fetch_params, Infrastructure::Response::create());
    if (!response)
        pending_response = get_response(*fetch_params);
    else
        report_if_blocked(*fetch_params, *response);
    pending_response->when_loaded([fetch_params, request, response, response_was_null = !response](NonnullRefPtr<Infrastructure::Response> resolved_response) mutable {
        dbgln_if(WEB_FETCH_DEBUG, "Fetch: Running 'main fetch' pending_response load callback");

        // AD-HOC: From here on, response processing captures fetchParams's task destination as it schedules work
        //         (fetch response handover's tasks, body pipe and body read). Record that the response has arrived
        //         (a network response was recorded as its headers came in), so consume_a_preloaded_resource()
        //         re-targets an in-flight preload's fetch only until then.
        fetch_params->control_block().set_response_arrived();

        if (response_was_null)
            response = resolved_response;
        // 14. If response is not a network error and response is not a filtered response, then:
        if (!response->is_network_error() && !is<Infrastructure::FilteredResponse>(*response)) {
            // 1. If request’s response tainting is "cors", then:
            if (request->response_tainting() == Infrastructure::Request::ResponseTainting::CORS) {
                // 1. Let headerNames be the result of extracting header list values given
                //    `Access-Control-Expose-Headers` and response’s header list.
                auto header_names_or_failure = response->header_list()->extract_header_list_values("Access-Control-Expose-Headers"sv);

                if (auto* header_names = header_names_or_failure.get_pointer<Vector<ByteString>>()) {
                    // 2. If request’s credentials mode is not "include" and headerNames contains `*`, then set
                    //    response’s CORS-exposed header-name list to all unique header names in response’s header
                    //    list.
                    if (request->credentials_mode() != Infrastructure::Request::CredentialsMode::Include && header_names->contains_slow("*"sv)) {
                        auto unique_header_names = response->header_list()->unique_names();
                        response->set_cors_exposed_header_name_list(move(unique_header_names));
                    }
                    // 3. Otherwise, if headerNames is not null or failure, then set response’s CORS-exposed
                    //    header-name list to headerNames.
                    else if (!header_names->is_empty()) {
                        response->set_cors_exposed_header_name_list(move(*header_names));
                    }
                }
            }

            // 2. Set response to the following filtered response with response as its internal response, depending
            //    on request’s response tainting:
            response = [&]() -> NonnullRefPtr<Infrastructure::Response> {
                switch (request->response_tainting()) {
                // -> "basic"
                case Infrastructure::Request::ResponseTainting::Basic:
                    // basic filtered response
                    return Infrastructure::BasicFilteredResponse::create(*response);
                // -> "cors"
                case Infrastructure::Request::ResponseTainting::CORS:
                    // CORS filtered response
                    return Infrastructure::CORSFilteredResponse::create(*response);
                // -> "opaque"
                case Infrastructure::Request::ResponseTainting::Opaque:
                    // opaque filtered response
                    return Infrastructure::OpaqueFilteredResponse::create(*response);
                default:
                    VERIFY_NOT_REACHED();
                }
            }();
        }

        // 15. Let internalResponse be response, if response is a network error, and response’s internal response
        //     otherwise.
        auto internal_response = response->is_network_error()
            ? NonnullRefPtr { *response }
            : static_cast<Infrastructure::FilteredResponse&>(*response).internal_response();

        // 16. If internalResponse’s URL list is empty, then set it to a clone of request’s URL list.
        // NOTE: A response’s URL list can be empty (for example, when the response represents an about URL).
        if (internal_response->url_list().is_empty()) {
            internal_response->set_url_list(request->url_list());
            internal_response->set_url_list_is_from_request(true);
        }

        // 17. Set internalResponse’s redirect taint to request’s redirect-taint.
        internal_response->set_redirect_taint(request->redirect_taint());

        // 18. If request is a navigation request, then set internalResponse's navigation timing allow values list
        //     to a clone of request's navigation timing allow values list.
        if (request->is_navigation_request())
            internal_response->set_navigation_timing_allow_values_list(request->navigation_timing_allow_values_list());

        // 19. If request’s timing allow failed flag is unset, then set internalResponse’s timing allow passed flag.
        // AD-HOC: A preloaded response has the flag if it passed the check for the request that it was fetched for. This
        //         one was never checked.
        if (!request->timing_allow_failed() && !fetch_params->preloaded_response_candidate().has<NonnullRefPtr<Infrastructure::Response>>())
            internal_response->set_timing_allow_passed(true);

        // 20. If response is not a network error and any of the following returns blocked
        auto report_violation = engine_violation_reporter(*fetch_params->engine_record(), request);
        if (!response->is_network_error() && (
                // - should internalResponse to request be blocked as mixed content
                MixedContent::should_response_to_request_be_blocked_as_mixed_content(request, internal_response) == Infrastructure::RequestOrResponseBlocking::Blocked
                // - should internalResponse to request be blocked by Content Security Policy
                || ContentSecurityPolicy::should_response_to_request_be_blocked_by_content_security_policy(*internal_response, request, report_violation) == ContentSecurityPolicy::Directives::Directive::Result::Blocked
                // - should internalResponse to request be blocked due to its MIME type
                || Infrastructure::should_response_to_request_be_blocked_due_to_its_mime_type(internal_response, request) == Infrastructure::RequestOrResponseBlocking::Blocked
                // - should internalResponse to request be blocked due to nosniff
                || Infrastructure::should_response_to_request_be_blocked_due_to_nosniff(internal_response, request) == Infrastructure::RequestOrResponseBlocking::Blocked)) {
            // then set response and internalResponse to a network error.
            fetch_params->discard_response_body(*internal_response);
            response = internal_response = Infrastructure::Response::network_error("Response was blocked"_string);
        }

        // 21. If response’s type is "opaque", internalResponse’s status is 206, internalResponse’s range-requested
        //     flag is set, and request’s header list does not contain `Range`, then set response and
        //     internalResponse to a network error.
        // NOTE: Traditionally, APIs accept a ranged response even if a range was not requested. This prevents a
        //       partial response from an earlier ranged request being provided to an API that did not make a range
        //       request.
        if (response->type() == Infrastructure::Response::Type::Opaque
            && internal_response->status() == 206
            && internal_response->range_requested()
            && !request->header_list()->contains("Range"sv)) {
            fetch_params->discard_response_body(*internal_response);
            response = internal_response = Infrastructure::Response::network_error("Response has status 206 and 'range-requested' flag set, but request has no 'Range' header"_string);
        }

        // 22. If response is not a network error and either request’s method is `HEAD` or `CONNECT`, or
        //     internalResponse’s status is a null body status, set internalResponse’s body to null and disregard
        //     any enqueuing toward it (if any).
        // NOTE: This standardizes the error handling for servers that violate HTTP.
        if (!response->is_network_error() && (request->method().is_one_of("HEAD"sv, "CONNECT"sv) || Infrastructure::is_null_body_status(internal_response->status())))
            internal_response->set_body({});

        // 23. If request’s integrity metadata is not the empty string, then:
        if (!request->integrity_metadata().is_empty()) {
            // 1. Let processBodyError be this step: run fetch response handover given fetchParams and a network
            //    error.
            auto process_body_error = [fetch_params] {
                fetch_response_handover(*fetch_params, Infrastructure::Response::network_error("Response body could not be processed"_string));
            };

            // 2. If response’s body is null, then run processBodyError and abort these steps.
            if (!response->body().has_value()) {
                process_body_error();
                return;
            }

            // 3. Let processBody given bytes be these steps:
            auto process_body = [request, response, fetch_params, process_body_error](ByteBuffer bytes) {
                // 1. If bytes do not match request’s integrity metadata, then run processBodyError and abort these steps.
                if (!RustFFI::fetch_sri_do_bytes_match_metadata_list(bytes.bytes(), request->integrity_metadata().raw_identity())) {
                    process_body_error();
                    return;
                }

                // 2. Set response’s body to bytes as a body.
                response->set_body(Infrastructure::ResponseBody::from_bytes(Core::ImmutableBytes::adopt(move(bytes))));

                // 3. Run fetch response handover given fetchParams and response.
                fetch_response_handover(*fetch_params, *response);
            };

            // 4. Fully read response’s body given processBody and processBodyError.
            // NB: The fetch's engine reads the body, and its executor runs processBody or processBodyError as the
            //     parallel queue that fully reading starts would.
            NonnullRefPtr engine_record = *fetch_params->engine_record();
            auto continue_after_the_read = [engine_record, process_body, process_body_error](Engine::WholeBodyReadResult result) {
                engine_record->defer([process_body, process_body_error, result = move(result)]() mutable {
                    result.visit(
                        [&](ByteBuffer& bytes) { process_body(move(bytes)); },
                        [&](Engine::WholeBodyReadFailure) { process_body_error(); });
                });
            };
            Engine::read_whole_body(*response->body(), move(continue_after_the_read));
        }
        // 24. Otherwise, run fetch response handover given fetchParams and response.
        else {
            fetch_response_handover(*fetch_params, *response);
        }
    });
}

using RequestEnvironment = Variant<Empty, NonnullRefPtr<Infrastructure::ReservedClientContextSnapshot const>, NonnullRefPtr<Infrastructure::ClientContextSnapshot const>>;

// https://fetch.spec.whatwg.org/#request-determine-the-environment
static RequestEnvironment determine_the_environment(Infrastructure::Request const& request)
{
    // 1. If request’s reserved client is non-null, then return request’s reserved client.
    if (auto const& reserved_client = request.reserved_client_snapshot())
        return NonnullRefPtr { *reserved_client };

    // 2. If request’s client is non-null, then return request’s client.
    if (auto const& client = request.client_snapshot())
        return NonnullRefPtr { *client };

    // 3. Return null.
    return Empty {};
}

// https://storage.spec.whatwg.org/#obtain-a-storage-key-for-non-storage-purposes
static StorageAPI::StorageKey obtain_a_storage_key_for_non_storage_purposes(RequestEnvironment const& environment)
{
    // 1. Let origin be environment’s origin if environment is an environment settings object; otherwise environment’s
    //    creation URL’s origin.
    auto origin = environment.visit(
        [](Empty) -> URL::Origin { VERIFY_NOT_REACHED(); },
        [](NonnullRefPtr<Infrastructure::ReservedClientContextSnapshot const> const& reserved_client) {
            return reserved_client->kind.visit(
                [](Infrastructure::SettingsObjectContext const& settings_object) { return settings_object.origin; },
                [&](Infrastructure::ReservedClientContext::Environment const&) { return reserved_client->environment.creation_url.origin(); });
        },
        [](NonnullRefPtr<Infrastructure::ClientContextSnapshot const> const& settings) { return settings->origin; });

    // 2. Return a tuple consisting of origin.
    return { move(origin) };
}

// https://fetch.spec.whatwg.org/#fetch-finale
void fetch_response_handover(Infrastructure::FetchParams const& fetch_params, Infrastructure::Response& response)
{
    dbgln_if(WEB_FETCH_DEBUG, "Fetch: Running 'fetch response handover' with: fetch_params @ {}, response @ {}", &fetch_params, &response);
    VERIFY(fetch_params.engine_record());
    NonnullRefPtr engine_record = *fetch_params.engine_record();

    // 1. Let timingInfo be fetchParams’s timing info.
    auto timing_info = fetch_params.timing_info();

    // AD-HOC: The WebDriver BiDi fetch error steps run here for a network error, and the response started steps for any
    //         other response.
    if (response.is_network_error()) {
        report_fetch_error(fetch_params, response.network_error_message().value_or("Network error"_string));
    } else {
        auto internal_response = response.unsafe_response();
        report_response_started(fetch_params, internal_response);
        if (fetch_params.request()->is_navigation_request() && !internal_response->network_transport().has_value())
            report_response_completed(fetch_params, internal_response);
    }

    // 2. If response is not a network error and fetchParams’s request’s client is a secure context, then set
    //    timingInfo’s server-timing headers to the result of getting, decoding, and splitting `Server-Timing` from
    //    response’s internal response’s header list.
    //    The user agent may decide to expose `Server-Timing` headers to non-secure contexts requests as well.
    // NOTE: Using response’s internal response is safe as exposing `Server-Timing` header data is guarded through the
    //       `Timing-Allow-Origin` header.
    // INTEROP: A navigation's reserved client describes its destination context. Use it so entry-point navigations
    //          collect timing headers even without an initiating client.
    auto request_environment = determine_the_environment(fetch_params.request());
    auto is_secure_context = request_environment.visit(
        [](Empty) { return false; },
        [](auto const& environment) { return environment->is_secure_context == Infrastructure::ClientContext::IsSecureContext::Yes; });
    if (!response.is_network_error() && is_secure_context) {
        if (auto server_timing_headers = response.unsafe_response()->header_list()->get_decode_and_split("Server-Timing"sv); server_timing_headers.has_value())
            timing_info->set_server_timing_headers(server_timing_headers.release_value());
    }

    // AD-HOC: The fetch's agent runs the rest of these steps when the response's delivery reaches it. Nothing is
    //         delivered once main fetch has ended.
    if (engine_record->main_fetch_has_ended())
        return;

    auto internal_response = response.unsafe_response();
    Engine::LocalBodyPresentation body = Engine::NullBody {};
    if (auto internal_body = internal_response->body().copy(); internal_body.has_value()) {
        internal_body->bytes().visit(
            [&](Core::ImmutableBytes const& bytes) {
                body = Engine::Delivered<Engine::NonNullLocalBodyHandle> { bytes };
            },
            [&](NonnullRefPtr<Engine::FetchByteChannel> const& channel) {
                engine_record->deliver_body(*channel);
                body = Engine::Delivered<Engine::NonNullLocalBodyHandle> { channel };
                internal_response->set_body(Infrastructure::ResponseBody { Infrastructure::ResponseBody::ReadThroughStream {}, internal_body->length() });
            },
            [](Infrastructure::ResponseBody::ReadThroughStream) { VERIFY_NOT_REACHED(); });
    }

    Optional<Engine::Event::ResponseDelivery::ManualRedirect> manual_redirect;
    if (auto manual_redirect_response = engine_record->take_manual_redirect_response()) {
        manual_redirect = Engine::Event::ResponseDelivery::ManualRedirect {
            .fetch_params = fetch_params,
            .response = manual_redirect_response.release_nonnull(),
            .continuation_id = engine_record->open_redirect_continuation_id(),
        };
    }

    Engine::Event::ResponseDelivery delivery {
        .response = response,
        .body = move(body),
        .timing_seed = timing_info->seed(),
        .manual_redirect = move(manual_redirect),
    };
    engine_record->main_fetch_hands_over(move(delivery));
}

// https://fetch.spec.whatwg.org/#concept-scheme-fetch
NonnullRefPtr<PendingResponse> scheme_fetch(Infrastructure::FetchParams const& fetch_params)
{
    dbgln_if(WEB_FETCH_DEBUG, "Fetch: Running 'scheme fetch' with: fetch_params @ {}", &fetch_params);

    // 1. If fetchParams is canceled, then return the appropriate network error for fetchParams.
    if (fetch_params.is_canceled())
        return PendingResponse::create(fetch_params, Infrastructure::Response::appropriate_network_error(fetch_params));

    // 2. Let request be fetchParams’s request.
    auto request = fetch_params.request();

    // 3. Switch on request’s current URL’s scheme and run the associated steps:
    // -> "about"
    if (request->current_url().scheme() == "about"sv) {
        // If request’s current URL’s path is the string "blank", then return a new response whose status message is
        // `OK`, header list is « (`Content-Type`, `text/html;charset=utf-8`) », and body is the empty byte sequence as
        // a body.
        // NOTE: URLs such as "about:config" are handled during navigation and result in a network error in the context
        //       of fetching.
        if (request->current_url().path_segment_count() == 1 && request->current_url().path_segments().first() == "blank"sv) {
            auto response = Infrastructure::Response::create();
            response->set_status_message("OK"sv);
            response->header_list()->append({ "Content-Type"sv, "text/html;charset=utf-8"sv });
            response->set_body(Infrastructure::byte_sequence_as_response_body(""sv.bytes()));

            return PendingResponse::create(fetch_params, response);
        }

        // FIXME: This is actually wrong, see note above.
        return nonstandard_resource_loader_file_or_http_network_fetch(fetch_params);
    }
    // -> "blob"
    else if (request->current_url().scheme() == "blob"sv) {
        // 1. Let blobURLEntry be request’s current URL’s blob URL entry.
        auto const& blob_url_entry = fetch_params.blob_url_entry();

        // 2. If request’s method is not `GET` or blobURLEntry is null, then return a network error. [FILEAPI]
        if (request->method() != "GET"sv || !blob_url_entry.has_value())
            return PendingResponse::create(fetch_params, Infrastructure::Response::network_error("Request has an invalid 'blob:' URL"_string));

        // 3. Let requestEnvironment be the result of determining the environment given request.
        auto request_environment = determine_the_environment(request);

        // 4. Let isTopLevelSelfFetch be false.
        bool is_top_level_self_fetch = false;

        // 5. If request’s client is non-null:
        if (auto const& client = request->client_snapshot()) {
            // 1. Let global be request’s client’s global object.
            // AD-HOC: The client's snapshot holds what the next step reads from global.
            auto request_environment_creation_url = request_environment.visit(
                [](Empty) -> URL::URL { VERIFY_NOT_REACHED(); },
                [](auto const& snapshot) { return snapshot->environment.creation_url; });

            // 2. If all of the following conditions are true:
            if (
                // global is a Window object;
                // global’s navigable is not null;
                // global’s navigable’s parent is null; and
                client->is_window_of_a_top_level_navigable == Infrastructure::ClientContextSnapshot::IsWindowOfATopLevelNavigable::Yes &&
                // requestEnvironment’s creation URL equals request’s current URL,
                request_environment_creation_url == request->current_url())
                // then set isTopLevelSelfFetch to true.
                is_top_level_self_fetch = true;
        }

        // 6. Let stringOrEnvironment be the result of these steps:
        auto string_or_environment = [&]() -> Variant<StorageAPI::StorageKey, FileAPI::TopLevelNavigation, FileAPI::TopLevelSelfFetch> {
            // 1. If request’s destination is "document", then return "top-level-navigation".
            if (request->destination() == Infrastructure::Request::Destination::Document)
                return FileAPI::TopLevelNavigation();

            // 2. If isTopLevelSelfFetch is true, then return "top-level-self-fetch".
            if (is_top_level_self_fetch)
                return FileAPI::TopLevelSelfFetch();

            // 3. Return requestEnvironment.
            // AD-HOC: requestEnvironment is given as its storage key for non-storage purposes, the only part of it that
            //         obtaining a blob object reads.
            return obtain_a_storage_key_for_non_storage_purposes(request_environment);
        }();

        // 7. Let blob be the result of obtaining a blob object given blobURLEntry and navigationOrEnvironment.
        auto maybe_blob_object = FileAPI::obtain_a_blob_object(blob_url_entry.value(), string_or_environment);

        // 8. If blob is not a Blob object, then return a network error.
        if (!maybe_blob_object.has_value())
            return PendingResponse::create(fetch_params, Infrastructure::Response::network_error("Failed to obtain a Blob object from 'blob:' URL"_string));

        auto const* blob_object = maybe_blob_object.value().get_pointer<FileAPI::SerializedBlobURLEntry::Blob>();
        if (!blob_object)
            return PendingResponse::create(fetch_params, Infrastructure::Response::network_error("Failed to obtain a Blob object from 'blob:' URL"_string));

        // NB: The response's body is a copy of the bytes it takes from the blob URL entry's object, which the process that
        //     made the blob can still write.
        auto blob_bytes = blob_object->data.bytes();

        // 9. Let response be a new response.
        auto response = Infrastructure::Response::create();

        // 10. Let fullLength be blob’s size.
        auto full_length = static_cast<u64>(blob_bytes.size());

        // 11. Let serializedFullLength be fullLength, serialized and isomorphic encoded.
        auto serialized_full_length = String::number(full_length);

        // 12. Let type be blob’s type.
        auto type = Utf16String::from_utf8(blob_object->type);

        // 13. If request’s header list does not contain `Range`:
        if (!request->header_list()->contains("Range"sv)) {
            // 1. Let bodyWithType be the result of safely extracting blob.
            // 2. Set response’s status message to `OK`.
            response->set_status_message("OK"sv);

            // 3. Set response’s body to bodyWithType’s body.
            // AD-HOC: The body stays null for a caller that takes it from the blob URL entry.
            if (fetch_params.caller_takes_body_from_blob_url_entry())
                response->set_body_sizes(0, full_length);
            else
                response->set_body(Infrastructure::byte_sequence_as_response_body(blob_bytes));

            // 4. Set response’s header list to « (`Content-Length`, serializedFullLength), (`Content-Type`, type) ».
            auto content_length_header = HTTP::Header::isomorphic_encode("Content-Length"sv, serialized_full_length);
            response->header_list()->append(move(content_length_header));

            auto content_type_header = HTTP::Header::isomorphic_encode("Content-Type"sv, type);
            response->header_list()->append(move(content_type_header));
        }
        // 14. Otherwise:
        else {
            // 1. Set response’s range-requested flag.
            response->set_range_requested(true);

            // 2. Let rangeHeader be the result of getting `Range` from request’s header list.
            auto const range_header = request->header_list()->get("Range"sv).value_or({});

            // 3. Let rangeValue be the result of parsing a single range header value given rangeHeader and true.
            auto maybe_range_value = HTTP::parse_single_range_header_value(range_header, true);

            // 4. If rangeValue is failure, then return a network error.
            if (!maybe_range_value.has_value())
                return PendingResponse::create(fetch_params, Infrastructure::Response::network_error("Failed to parse single range header value"_string));

            // 5. Let (rangeStart, rangeEnd) be rangeValue.
            auto& [range_start, range_end] = maybe_range_value.value();

            // 6. If rangeStart is null:
            if (!range_start.has_value()) {
                VERIFY(range_end.has_value());

                // AD-HOC: The steps below go below zero for a suffix that is longer than the blob. Such a suffix selects
                //         the whole blob, and no suffix selects anything of an empty one.
                if (full_length == 0)
                    return PendingResponse::create(fetch_params, Infrastructure::Response::network_error("A suffix range of an empty blob selects nothing"_string));
                range_end = min(*range_end, full_length);

                // 1. Set rangeStart to fullLength − rangeEnd.
                range_start = full_length - *range_end;

                // 2. Set rangeEnd to rangeStart + rangeEnd − 1.
                range_end = *range_start + *range_end - 1;
            }
            // 7. Otherwise:
            else {
                // 1. If rangeStart is greater than or equal to fullLength, then return a network error.
                if (*range_start >= full_length)
                    return PendingResponse::create(fetch_params, Infrastructure::Response::network_error("rangeStart is greater than or equal to fullLength"_string));

                // 2. If rangeEnd is null or rangeEnd is greater than or equal to fullLength, then set rangeEnd to fullLength − 1.
                if (!range_end.has_value() || *range_end >= full_length)
                    range_end = full_length - 1;
            }

            // 8. Let slicedBlob be the result of invoking slice blob given blob, rangeStart, rangeEnd + 1, and type.
            auto sliced_blob_bytes = slice_blob_bytes(blob_bytes, static_cast<i64>(*range_start), static_cast<i64>(*range_end + 1));

            // 9. Let slicedBodyWithType be the result of safely extracting slicedBlob.
            // 10. Set response’s body to slicedBodyWithType’s body.
            response->set_body(Infrastructure::byte_sequence_as_response_body(sliced_blob_bytes));

            // 11. Let serializedSlicedLength be slicedBlob’s size, serialized and isomorphic encoded.
            auto serialized_sliced_length = String::number(sliced_blob_bytes.size());

            // 12. Let contentRange be the result of invoking build a content range given rangeStart, rangeEnd, and fullLength.
            auto content_range = HTTP::build_content_range(*range_start, *range_end, full_length);

            // 13. Set response’s status to 206.
            response->set_status(206);

            // 14. Set response’s status message to `Partial Content`.
            response->set_status_message("Partial Content"sv);

            // 15. Set response’s header list to «

            // (`Content-Length`, serializedSlicedLength),
            auto content_length_header = HTTP::Header::isomorphic_encode("Content-Length"sv, serialized_sliced_length);
            response->header_list()->append(move(content_length_header));

            // (`Content-Type`, type),
            auto content_type_header = HTTP::Header::isomorphic_encode("Content-Type"sv, type);
            response->header_list()->append(move(content_type_header));

            // (`Content-Range`, contentRange) ».
            auto content_range_header = HTTP::Header::isomorphic_encode("Content-Range"sv, content_range);
            response->header_list()->append(move(content_range_header));
        }

        // 15. Return response.
        return PendingResponse::create(fetch_params, response);
    }
    // -> "data"
    else if (request->current_url().scheme() == "data"sv) {
        // 1. Let dataURLStruct be the result of running the data: URL processor on request’s current URL.
        auto data_url_struct = Infrastructure::process_data_url(request->current_url());

        // 2. If dataURLStruct is failure, then return a network error.
        if (data_url_struct.is_error())
            return PendingResponse::create(fetch_params, Infrastructure::Response::network_error("Failed to process 'data:' URL"_string));

        // 3. Let mimeType be dataURLStruct’s MIME type, serialized.
        auto const& mime_type = data_url_struct.value().mime_type.serialized();

        // 4. Return a new response whose status message is `OK`, header list is « (`Content-Type`, mimeType) », and
        //    body is dataURLStruct’s body as a body.
        auto response = Infrastructure::Response::create();
        response->set_status_message("OK"sv);

        auto header = HTTP::Header::isomorphic_encode("Content-Type"sv, mime_type);
        response->header_list()->append(move(header));

        response->set_body(Infrastructure::byte_sequence_as_response_body(data_url_struct.value().body));
        return PendingResponse::create(fetch_params, response);
    }
    // -> "file"
    // AD-HOC: "resource"
    else if (request->current_url().scheme() == "file"sv || request->current_url().scheme() == "resource"sv) {
        // For now, unfortunate as it is, file: URLs are left as an exercise for the reader.
        // When in doubt, return a network error.

        auto error = PendingResponse::create(fetch_params, Infrastructure::Response::network_error("Request with 'file:' or 'resource:' URL blocked"_string));

        auto const* origin = request->origin().get_pointer<URL::Origin>();
        if (!origin)
            return error;

        auto origin_is_allowed = [&] {
            // Only a client that itself came from a file:// URL may reach the local file system. Traversing to a file://
            // entry or reloading it fetches it with the client of the document it replaces, though, which can be an
            // error page or the PDF viewer. The Hub process decides whether the entry may read the file.
            if (request->current_url().scheme() == "file"sv)
                return origin->is_file_origin() || (request->mode() == Infrastructure::Request::Mode::Navigate && (request->history_navigation() || request->reload_navigation()));

            return can_load_bundled_resources(request);
        };

        bool browser_initiated_navigation = !request->client_snapshot() && request->mode() == Infrastructure::Request::Mode::Navigate;
        if (!browser_initiated_navigation && !origin_is_allowed())
            return error;

        // Allow file:// pages to load subresources (scripts, styles, fonts, etc.) from other file:// URLs,
        // but block the fetch() API and other requests without a destination from reading arbitrary files.
        // Requests made via fetch() have an empty destination, so we use that to distinguish between
        // subresource loads initiated by the browser (which have a destination) and programmatic fetches
        // (which do not). This prevents data exfiltration via fetch() from file:// pages.
        if (request->current_url().scheme() == "file"sv && !request->destination().has_value())
            return error;

        return nonstandard_resource_loader_file_or_http_network_fetch(fetch_params);
    }
    // AD-HOC: The Hub process serves the files of WebExtensions, and decides which of them the requesting process may
    //         load. It fails a request for one it may not load as it fails one for a file that does not exist.
    else if (URL::is_extension_scheme(request->current_url().scheme())) {
        return nonstandard_resource_loader_file_or_http_network_fetch(fetch_params);
    }
    // -> HTTP(S) scheme
    else if (Infrastructure::is_http_or_https_scheme(request->current_url().scheme())) {
        // Return the result of running HTTP fetch given fetchParams.
        return http_fetch(fetch_params);
    }

    // 4. Return a network error.
    auto message = request->current_url().scheme() == "about"sv
        ? "Request has invalid 'about:' URL, only 'about:blank' can be fetched"_string
        : "Request URL has invalid scheme, must be one of 'about', 'blob', 'data', 'file', 'http', or 'https'"_string;
    return PendingResponse::create(fetch_params, Infrastructure::Response::network_error(move(message)));
}

// https://w3c.github.io/ServiceWorker/#on-fetch-request-algorithm
// NB: The steps of Handle Fetch that return null without a service worker registration. The agent that started the
//     fetch runs the others.
static bool handle_fetch_returns_null_without_a_registration(Infrastructure::Request const& request)
{
    using Destination = Infrastructure::Request::Destination;

    // 7. Assert: request's destination is not "serviceworker".
    // AD-HOC: A link element whose rel is "modulepreload" and whose as is "serviceworker" fetches a request with this
    //         destination, which no service worker handles.
    if (request.destination() == Destination::ServiceWorker)
        return true;

    // 8. If request's destination is either "embed" or "object", then:
    if (request.destination() == Destination::Embed || request.destination() == Destination::Object) {
        // 1. Return null.
        return true;
    }

    // 9. Else if request is a non-subresource request, then:
    if (request.is_non_subresource_request()) {
        auto const& reserved_client = request.reserved_client_snapshot();

        // 1. If reservedClient is not null and is an environment settings object, then:
        if (reserved_client && reserved_client->kind.has<Infrastructure::SettingsObjectContext>()) {
            // 1. If reservedClient is not a secure context, return null.
            if (reserved_client->is_secure_context == Infrastructure::ReservedClientContext::IsSecureContext::No)
                return true;
        }
        // 2. Else:
        else {
            // 1. If request's url is not a potentially trustworthy URL, return null.
            // AD-HOC: This is the request's current URL, so that a registration can match the URL a redirect leads to.
            if (SecureContexts::is_url_potentially_trustworthy(request.current_url()) != SecureContexts::Trustworthiness::PotentiallyTrustworthy)
                return true;
        }

        // 3. If request is a navigation request and the navigation triggering it was initiated with a shift+reload or
        //    equivalent, return null.
        // AD-HOC: This is a navigation with the "reload" cache mode, which the navigations of child navigables have too
        //         while a document that was reloaded so loads.
        //         https://github.com/w3c/ServiceWorker/issues/952
        if (request.is_navigation_request() && request.cache_mode() == HTTP::CacheMode::Reload)
            return true;

        // 4. Assert reservedClient is not null.
        // AD-HOC: A request with no reserved client has no client to match a registration for. A report's request is
        //         one.
        // FIXME: So is the request of a module script that a module worker's script imports, which the worker's own
        //        active service worker should handle.
        return !reserved_client;
    }

    // 10. Else if request is a subresource request, then:
    if (request.is_subresource_request()) {
        // 1. If client's active service worker is non-null, set registration to client's active service worker's
        //    containing service worker registration.
        // 2. Else, return null.
        auto const& client = request.client_snapshot();
        return !client || !client->active_service_worker.has_value();
    }

    // AD-HOC: A request that is neither has no registration.
    return true;
}

static NonnullRefPtr<PendingResponse> http_fetch_after_handle_fetch(Infrastructure::FetchParams const&, MakeCORSPreflight, RefPtr<Infrastructure::Response> response, RefPtr<Infrastructure::Response> internal_response);

// https://fetch.spec.whatwg.org/#concept-http-fetch
NonnullRefPtr<PendingResponse> http_fetch(Infrastructure::FetchParams const& fetch_params, MakeCORSPreflight make_cors_preflight)
{
    dbgln_if(WEB_FETCH_DEBUG, "Fetch: Running 'HTTP fetch' with: fetch_params @ {}, make_cors_preflight = {}",
        &fetch_params, make_cors_preflight == MakeCORSPreflight::Yes ? "Yes"sv : "No"sv);

    // 1. Let request be fetchParams’s request.
    auto request = fetch_params.request();

    // 2. Let response and internalResponse be null.
    // NB: http_fetch_after_handle_fetch() takes them.

    // 3. If request’s service-workers mode is "all", then:
    // OPTIMIZATION: Not for a request that handle fetch returns null for whatever the service worker registrations are.
    auto* engine_record = fetch_params.engine_record();
    if (request->service_workers_mode() == Infrastructure::Request::ServiceWorkersMode::All
        && engine_record && !engine_record->is_stopped()
        && !handle_fetch_returns_null_without_a_registration(*request)) {
        // 1. Let requestForServiceWorker be a clone of request.
        auto request_for_service_worker = request->clone();

        // 2. If requestForServiceWorker’s body is non-null, then:
        if (!request_for_service_worker->body().has<Empty>()) {
            // FIXME: 1. Let transformStream be a new TransformStream.
            // FIXME: 2. Let transformAlgorithm given chunk be these steps:
            // FIXME: 3. Set up transformStream with transformAlgorithm set to transformAlgorithm.
            // FIXME: 4. Set requestForServiceWorker’s body’s stream to the result of requestForServiceWorker’s body’s stream
            //           piped through transformStream.
        }

        // 3. Let serviceWorkerStartTime be the coarsened shared current time given fetchParams’s cross-origin isolated
        //    capability.
        auto service_worker_start_time = HighResolutionTime::coarsened_shared_current_time(fetch_params.cross_origin_isolated_capability());

        // 4. Let fetchResponse be the result of invoking handle fetch for requestForServiceWorker, with fetchParams’s
        //    controller and fetchParams’s cross-origin isolated capability.
        // NB: The agent that started the fetch runs handle fetch, and resolves the wait with what it returns.
        auto returned_pending_response = PendingResponse::create(fetch_params);
        engine_record->wait_for_handle_fetch(fetch_params, move(request_for_service_worker), [fetch_params = NonnullRefPtr { fetch_params }, make_cors_preflight, request, service_worker_start_time, returned_pending_response](RefPtr<Infrastructure::Response> response) {
            RefPtr<Infrastructure::Response> internal_response;

            // 5. If fetchResponse is a response:
            if (response) {
                // 1. Set response to fetchResponse.
                // 2. Set fetchParams’s timing info’s final service worker start time to serviceWorkerStartTime.
                fetch_params->timing_info()->set_final_service_worker_start_time(service_worker_start_time);

                // FIXME: 3. Set fetchParams’s timing info’s service worker timing info to response’s service worker
                //           timing info.

                // 4. If request’s body is non-null, then cancel request’s body’s stream with undefined.
                if (!request->body().has<Empty>()) {
                    // FIXME: Implement cancelling streams
                }

                // 5. Set internalResponse to response, if response is not a filtered response; otherwise to response’s
                //    internal response.
                internal_response = response->unsafe_response();

                // 6. Run the WebDriver BiDi response started steps with request and response.
                // NB: Main fetch runs them for the response that it hands over.

                // 7. If one of the following is true
                if (
                    // - response’s type is "error"
                    response->type() == Infrastructure::Response::Type::Error
                    // - request’s mode is "same-origin" and response’s type is "cors"
                    || (request->mode() == Infrastructure::Request::Mode::SameOrigin && response->type() == Infrastructure::Response::Type::CORS)
                    // - request’s mode is not "no-cors" and response’s type is "opaque"
                    || (request->mode() != Infrastructure::Request::Mode::NoCORS && response->type() == Infrastructure::Response::Type::Opaque)
                    // - request’s redirect mode is not "manual" and response’s type is "opaqueredirect"
                    || (request->redirect_mode() != Infrastructure::Request::RedirectMode::Manual && response->type() == Infrastructure::Response::Type::OpaqueRedirect)
                    // - request’s redirect mode is not "follow" and response’s URL list has more than one item.
                    || (request->redirect_mode() != Infrastructure::Request::RedirectMode::Follow && response->url_list().size() > 1)) {
                    // then return a network error.
                    fetch_params->discard_response_body(*internal_response);
                    returned_pending_response->resolve(Infrastructure::Response::network_error("Invalid request/response state combination"_string));
                    return;
                }
            }
            // FIXME: 6. Otherwise, if fetchResponse is a service worker timing info, then set fetchParams’s timing
            //           info’s service worker timing info to fetchResponse.

            http_fetch_after_handle_fetch(*fetch_params, make_cors_preflight, move(response), move(internal_response))->when_loaded([returned_pending_response](NonnullRefPtr<Infrastructure::Response> response) {
                returned_pending_response->resolve(move(response));
            });
        });
        return returned_pending_response;
    }

    return http_fetch_after_handle_fetch(fetch_params, make_cors_preflight, nullptr, nullptr);
}

static URL::URL content_blocker_source_url_for_request(Infrastructure::Request& request)
{
    if (request.destination().has_value() && request.destination().value() == Infrastructure::Request::Destination::Document)
        return request.current_url();

    if (auto const& client = request.client_snapshot())
        return client->content_blocker_source_url;

    return request.current_url();
}

static Optional<URL::URL> top_level_creation_url_for_request(Infrastructure::Request const& request)
{
    if (auto const& reserved_client = request.reserved_client_snapshot())
        return reserved_client->environment.top_level_creation_url;
    if (auto const& client = request.client_snapshot())
        return client->environment.top_level_creation_url;
    return {};
}

static void apply_content_blocker_policies(Infrastructure::FetchParams const& fetch_params, Infrastructure::Response& response)
{
    auto& request = *fetch_params.request();
    auto& blocker = ContentBlocker::the();
    if (!request.is_navigation_request() || !fetch_params.caller_processes_manual_redirects() || response.is_network_error() || !blocker.has_rules())
        return;
    if (!fetch_params.engine_record()->network_loader().content_blocking_enabled_for_url(top_level_creation_url_for_request(request)))
        return;

    auto type = ContentBlocker::resource_type_from_fetch_metadata(request.destination(), request.initiator_type(), request.mode());
    auto policies = blocker.csp_directives(request.current_url(), content_blocker_source_url_for_request(request), type, request.method());
    if (policies.is_empty() || !HTTP::is_header_value(policies))
        return;
    auto internal_response = response.unsafe_response();
    HTTP::Header policy { "Content-Security-Policy"sv, move(policies) };
    auto headers = HTTP::HeaderList::create(internal_response->header_list()->headers());
    headers->append(policy);
    internal_response->set_header_list(move(headers));
    if (response.header_list() != internal_response->header_list())
        response.header_list()->append(move(policy));
}

static ContentBlocker::Result check_content_blocker(Infrastructure::FetchParams const& fetch_params)
{
    auto& request = *fetch_params.request();
    auto& blocker = ContentBlocker::the();
    if (!blocker.has_rules() || !Infrastructure::is_http_or_https_scheme(request.current_url().scheme()))
        return {};
    if (!fetch_params.engine_record()->network_loader().content_blocking_enabled_for_url(top_level_creation_url_for_request(request)))
        return {};

    auto type = ContentBlocker::resource_type_from_fetch_metadata(request.destination(), request.initiator_type(), request.mode());
    return blocker.check_request(request.current_url(), content_blocker_source_url_for_request(request), type, request.method());
}

static bool allows_content_blocker_redirects(Infrastructure::FetchParams const& fetch_params)
{
    if (!fetch_params.engine_record()->network_loader().allows_content_blocker_redirects())
        return false;

    using Destination = Infrastructure::Request::Destination;
    auto& request = *fetch_params.request();
    auto const& destination = request.destination().has_value() ? request.destination() : request.original_destination();
    if (destination == Destination::Worker || destination == Destination::SharedWorker || destination == Destination::ServiceWorker)
        return false;
    return destination != Destination::Script || !request.client_snapshot() || request.client_snapshot()->global_kind != Infrastructure::ClientContext::GlobalKind::Worker;
}

void remove_blocked_query_parameters(Infrastructure::FetchParams const& fetch_params)
{
    auto& url = fetch_params.request()->current_url();
    if (!url.query().has_value())
        return;

    auto result = check_content_blocker(fetch_params);
    if (result.rewritten_url.has_value() && allows_content_blocker_redirects(fetch_params))
        url.set_query(result.rewritten_url->query());
}

static RefPtr<Infrastructure::Response> content_blocker_replacement(Infrastructure::Request const& request, ContentBlocker::Result const& result)
{
    if (!result.redirect.has_value() || result.redirect->scheme() != "data"sv || !request.method().is_one_of("GET"sv, "HEAD"sv))
        return {};

    auto data = Infrastructure::process_data_url(*result.redirect);
    if (data.is_error())
        return {};

    auto response = Infrastructure::Response::create();
    response->set_url_list(request.url_list());
    response->set_method(request.method());
    response->set_status_message("OK"sv);
    response->header_list()->append(HTTP::Header::isomorphic_encode("Content-Type"sv, data.value().mime_type.serialized()));
    response->header_list()->append({ "Cache-Control"sv, "no-store"sv });
    response->header_list()->append({ "Cross-Origin-Resource-Policy"sv, "cross-origin"sv });
    if (request.response_tainting() == Infrastructure::Request::ResponseTainting::CORS) {
        response->header_list()->append({ "Access-Control-Allow-Origin"sv, request.byte_serialize_origin() });
        response->header_list()->append({ "Access-Control-Allow-Credentials"sv, "true"sv });
    }
    if (request.method() == "GET"sv)
        response->set_body(Infrastructure::byte_sequence_as_response_body(data.value().body));
    return response;
}

static RefPtr<Infrastructure::Response> content_blocker_response(Infrastructure::FetchParams const& fetch_params)
{
    auto result = check_content_blocker(fetch_params);
    if (!result.blocked)
        return {};

    auto& request = *fetch_params.request();
    fetch_params.engine_record()->network_loader().did_block_resource(request.current_url(), request.destination());
    if (allows_content_blocker_redirects(fetch_params)) {
        if (auto replacement = content_blocker_replacement(request, result))
            return replacement;
    }
    auto response = Infrastructure::Response::blocked_network_error(Requests::NetworkError::BlockedByContentBlocker);
    report_if_blocked(fetch_params, response);
    return response;
}

// https://fetch.spec.whatwg.org/#concept-http-fetch
static NonnullRefPtr<PendingResponse> http_fetch_after_handle_fetch(Infrastructure::FetchParams const& fetch_params, MakeCORSPreflight make_cors_preflight, RefPtr<Infrastructure::Response> response, RefPtr<Infrastructure::Response> internal_response)
{
    auto request = fetch_params.request();

    RefPtr<PendingResponse> pending_actual_response;

    auto returned_pending_response = PendingResponse::create(fetch_params);

    // 4. If response is null, then:
    if (response) {
        pending_actual_response = PendingResponse::create(fetch_params, Infrastructure::Response::create());
    } else if (auto blocked_response = content_blocker_response(fetch_params)) {
        // AD-HOC: Fetch has no content-blocking step. A local replacement needs neither a preflight nor a cache
        //         lookup, but still goes through the response checks.
        if (blocked_response->is_network_error())
            return PendingResponse::create(fetch_params, blocked_response.release_nonnull());
        pending_actual_response = PendingResponse::create(fetch_params, blocked_response.release_nonnull());
    } else {
        // 1. If makeCORSPreflight is true and one of these conditions is true:
        RefPtr<PendingResponse> pending_preflight_response;
        if (make_cors_preflight == MakeCORSPreflight::Yes) {
            auto& preflight_cache = fetch_params.engine_record()->preflight_cache();

            // - There is no method cache entry match for request's method using request,
            //   and either request's method is not a CORS-safelisted method or request's use-CORS-preflight flag is set.
            bool method_needs_preflight = !preflight_cache.is_a_method_cache_entry_match(*request, request->method())
                && (!HTTP::is_cors_safelisted_method(request->method()) || request->use_cors_preflight());

            // - There is at least one item in the CORS-unsafe request-header names with request's header list for
            //   which there is no header-name cache entry match using request.
            bool headers_need_preflight = !preflight_cache.is_a_header_name_cache_entry_match_for_each(*request, Infrastructure::get_cors_unsafe_header_names(request->header_list()));

            if (method_needs_preflight || headers_need_preflight) {
                // 1. Let preflightResponse be the result of running CORS-preflight fetch given request.
                pending_preflight_response = cors_preflight_fetch(fetch_params);

                // NOTE: Step 2 is performed in pending_preflight_response's load callback below.
            }
        }
        // NOTE: This step checks the CORS-preflight cache and if there is no suitable entry it performs a
        //       CORS-preflight fetch which, if successful, populates the cache. The purpose of the CORS-preflight
        //       fetch is to ensure the fetched resource is familiar with the CORS protocol. The cache is there to
        //       minimize the number of CORS-preflight fetches.

        auto fetch_main_content = [fetch_params = NonnullRefPtr { fetch_params }] {
            auto request = fetch_params->request();

            // 2. If request’s redirect mode is "follow", then set request’s service-workers mode to "none".
            // NOTE: Redirects coming from the network (as opposed to from a service worker) are not to be exposed to a
            //       service worker.
            if (request->redirect_mode() == Infrastructure::Request::RedirectMode::Follow)
                request->set_service_workers_mode(Infrastructure::Request::ServiceWorkersMode::None);

            // 3. Set response and internalResponse to the result of running HTTP-network-or-cache fetch given fetchParams.
            return http_network_or_cache_fetch(*fetch_params);
        };

        if (pending_preflight_response) {
            pending_actual_response = PendingResponse::create(fetch_params);
            pending_preflight_response->when_loaded([returned_pending_response, pending_actual_response = NonnullRefPtr { *pending_actual_response }, fetch_main_content](NonnullRefPtr<Infrastructure::Response> preflight_response) {
                dbgln_if(WEB_FETCH_DEBUG, "Fetch: Running 'HTTP fetch' pending_preflight_response load callback");

                // 2. If preflightResponse is a network error, then return preflightResponse.
                if (preflight_response->is_network_error()) {
                    returned_pending_response->resolve(preflight_response);
                    return;
                }

                auto pending_main_content_response = fetch_main_content();
                pending_main_content_response->when_loaded([pending_actual_response](NonnullRefPtr<Infrastructure::Response> main_content_response) {
                    dbgln_if(WEB_FETCH_DEBUG, "Fetch: Running 'HTTP fetch' pending_main_content_response load callback");
                    pending_actual_response->resolve(main_content_response);
                });
            });
        } else {
            pending_actual_response = fetch_main_content();
        }
    }

    pending_actual_response->when_loaded([fetch_params = NonnullRefPtr { fetch_params }, request, response, internal_response, returned_pending_response, response_was_null = !response](NonnullRefPtr<Infrastructure::Response> resolved_actual_response) mutable {
        dbgln_if(WEB_FETCH_DEBUG, "Fetch: Running 'HTTP fetch' pending_actual_response load callback");
        if (response_was_null) {
            response = internal_response = resolved_actual_response;
            // 4. If request’s response tainting is "cors" and a CORS check for request and response returns failure,
            //    then return a network error.
            // NOTE: As the CORS check is not to be applied to responses whose status is 304 or 407, or responses from
            //       a service worker for that matter, it is applied here.
            if (request->response_tainting() == Infrastructure::Request::ResponseTainting::CORS
                && !cors_check(request, *response)) {
                fetch_params->discard_response_body(*response);
                returned_pending_response->resolve(Infrastructure::Response::network_error("Request with 'cors' response tainting failed CORS check"_string));
                return;
            }

            // 5. If the TAO check for request and response returns failure, then set request’s timing allow failed flag.
            if (!tao_check(request, *response))
                request->set_timing_allow_failed(true);
        }

        // 5. If either request’s response tainting or response’s type is "opaque", and the cross-origin resource
        //    policy check with request’s origin, request’s client, request’s destination, and internalResponse returns
        //    blocked, then return a network error.
        // NOTE: The cross-origin resource policy check runs for responses coming from the network and responses coming
        //       from the service worker. This is different from the CORS check, as request’s client and the service
        //       worker can have different embedder policies.
        // NB: request's policy container is a copy of its client's, or a new one when it has no client.
        auto const& client_embedder_policy = request->policy_container().get<NonnullRefPtr<HTML::PolicyContainer const>>()->embedder_policy;
        // AD-HOC: Skip the check for network errors. They have no URL for the check to compare origins with, and
        //         blocking one would only replace it with another network error.
        if (!internal_response->is_network_error()
            && (request->response_tainting() == Infrastructure::Request::ResponseTainting::Opaque || response->type() == Infrastructure::Response::Type::Opaque)
            && cross_origin_resource_policy_check(request->origin().get<URL::Origin>(), client_embedder_policy, *internal_response) == Infrastructure::RequestOrResponseBlocking::Blocked) {
            fetch_params->discard_response_body(*internal_response);
            returned_pending_response->resolve(Infrastructure::Response::network_error("Response was blocked by cross-origin resource policy check"_string));
            return;
        }

        // AD-HOC: The content blocker adds CSP to the navigation itself, once even if a service worker forwards the
        //         request. Fetch has no such step.
        apply_content_blocker_policies(*fetch_params, *response);

        RefPtr<PendingResponse> inner_pending_response;

        // 6. If internalResponse’s status is a redirect status:
        if (Infrastructure::is_redirect_status(internal_response->status())) {
            // 1. If request is a navigation request, then append to request's navigation timing allow values list
            //    given request and internalResponse.
            if (request->is_navigation_request())
                request->append_to_navigation_timing_allow_values_list(*internal_response);

            // FIXME: 2. If internalResponse’s status is not 303, request’s body is non-null, and the connection uses HTTP/2,
            //           then user agents may, and are even encouraged to, transmit an RST_STREAM frame.
            // NOTE: 303 is excluded as certain communities ascribe special status to it.

            // 3. Switch on request’s redirect mode:
            switch (request->redirect_mode()) {
            // -> "error"
            case Infrastructure::Request::RedirectMode::Error:
                // 1. Set response to a network error.
                response = Infrastructure::Response::network_error("Request with 'error' redirect mode received redirect response"_string);
                break;
            // -> "manual"
            case Infrastructure::Request::RedirectMode::Manual:
                // 1. If request’s mode is "navigate", then set fetchParams’s controller’s next manual redirect steps
                //    to run HTTP-redirect fetch given fetchParams and response.
                // NB: The agent sets the steps when main fetch hands the redirect over, with the response the
                //     fetch's engine record keeps for the handover.
                // AD-HOC: Only the fetch of a navigation itself processes the next manual redirect. A service worker's
                //         `fetch(event.request)` and a navigation preload get an opaque-redirect filtered response.
                if (request->mode() == Infrastructure::Request::Mode::Navigate && fetch_params->caller_processes_manual_redirects()) {
                    // AD-HOC: The WebDriver BiDi response completed steps run here for a navigation's redirect, before
                    //         main fetch hands it over, as only a navigation's final response reports them later.
                    report_response_completed(fetch_params, *internal_response);

                    auto* engine_record = fetch_params->engine_record();
                    VERIFY(engine_record);
                    auto const& network_transport = internal_response->network_transport();
                    auto* network_transport_handle = network_transport.has_value() ? network_transport->handle.ptr() : nullptr;
                    engine_record->open_redirect_continuation(network_transport_handle, *response);
                }
                // 2. Otherwise, set response to an opaque-redirect filtered response whose internal response is
                //    internalResponse.
                else {
                    response = Infrastructure::OpaqueRedirectFilteredResponse::create(*internal_response);
                }
                break;
            // -> "follow"
            case Infrastructure::Request::RedirectMode::Follow:
                // 1. Run the WebDriver BiDi response completed steps with request and response.
                report_response_completed(fetch_params, *internal_response);

                // 2. Set response to the result of running HTTP-redirect fetch given fetchParams and response.
                inner_pending_response = http_redirect_fetch(*fetch_params, *response);
                break;
            default:
                VERIFY_NOT_REACHED();
            }
        }

        if (inner_pending_response) {
            inner_pending_response->when_loaded([returned_pending_response](NonnullRefPtr<Infrastructure::Response> response) {
                dbgln_if(WEB_FETCH_DEBUG, "Fetch: Running 'HTTP fetch' inner_pending_response load callback");
                returned_pending_response->resolve(response);
            });
        } else {
            returned_pending_response->resolve(*response);
        }
    });

    // 7. Return response.
    // NOTE: Typically internalResponse’s body’s stream is still being enqueued to after returning.
    return returned_pending_response;
}

// https://fetch.spec.whatwg.org/#concept-http-redirect-fetch
// NB: These are the steps that check the redirect and prepare the request for its next hop, which return either the
//     response that HTTP-redirect fetch returns, or the recursive that main fetch runs the hop with.
RedirectHopPreparation prepare_redirect_hop(Infrastructure::FetchParams const& fetch_params, Infrastructure::Response& response)
{
    dbgln_if(WEB_FETCH_DEBUG, "Fetch: Running 'HTTP-redirect fetch' with: fetch_params @ {}, response = {}", &fetch_params, &response);

    // 1. Let request be fetchParams’s request.
    auto request = fetch_params.request();

    // 2. Let internalResponse be response, if response is not a filtered response; otherwise response’s internal
    //    response.
    auto internal_response = response.unsafe_response();

    // 3. Let locationURL be internalResponse’s location URL given request’s current URL’s fragment.
    auto location_url_or_error = internal_response->location_url(request->current_url().fragment());

    // 4. If locationURL is null, then return response.
    if (!location_url_or_error.is_error() && !location_url_or_error.value().has_value())
        return NonnullRefPtr { response };

    // AD-HOC: Navigation responses have a RequestServer transfer lease so they can move through the UI process.
    //         This response will be discarded in favor of either a network error or the redirect response, so
    //         release its lease and stop the request if it is still active. A manual redirect's response is
    //         discarded when the agent answers the redirect.
    // NB: The body of a redirect that has a location URL is stopped as the redirect is followed, so that the network
    //     process learns that the request ended in a redirect rather than in a stop. A redirect that a check below
    //     fails is followed no further.
    if (request->redirect_mode() != Infrastructure::Request::RedirectMode::Manual)
        fetch_params.discard_response_body(*internal_response, location_url_or_error.is_error() ? Engine::BodyStopReason::Stopped : Engine::BodyStopReason::RedirectIsFollowed);

    // 5. If locationURL is failure, then return a network error.
    if (location_url_or_error.is_error())
        return Infrastructure::Response::network_error("Request redirect URL is invalid"_string);

    auto location_url = location_url_or_error.release_value().release_value();

    // 6. If locationURL’s scheme is not an HTTP(S) scheme, then return a network error.
    // AD-HOC: A webRequest listener of a WebExtension may redirect a request to a web-accessible file of its extension.
    //         A page may load such a file anyway, and the Hub serves the file only to a process that may load it.
    if (!Infrastructure::is_http_or_https_scheme(location_url.scheme()) && !URL::is_extension_scheme(location_url.scheme()))
        return Infrastructure::Response::network_error("Request redirect URL must have HTTP or HTTPS scheme"_string);

    // 7. If request’s redirect count is 20, then return a network error.
    if (request->redirect_count() == 20)
        return Infrastructure::Response::network_error("Request has reached maximum redirect count of 20"_string);

    // 8. Increase request’s redirect count by 1.
    request->set_redirect_count(request->redirect_count() + 1);

    // 9. If request’s mode is "cors", locationURL includes credentials, and request’s origin is not same origin with
    //    locationURL’s origin, then return a network error.
    if (request->mode() == Infrastructure::Request::Mode::CORS
        && location_url.includes_credentials()
        && request->origin().has<URL::Origin>()
        && !request->origin().get<URL::Origin>().is_same_origin(location_url.origin())) {
        return Infrastructure::Response::network_error("Request with 'cors' mode and different URL and request origin must not include credentials in redirect URL"_string);
    }

    // 10. If request’s response tainting is "cors" and locationURL includes credentials, then return a network error.
    // NOTE: This catches a cross-origin resource redirecting to a same-origin URL.
    if (request->response_tainting() == Infrastructure::Request::ResponseTainting::CORS && location_url.includes_credentials())
        return Infrastructure::Response::network_error("Request with 'cors' response tainting must not include credentials in redirect URL"_string);

    // 11. If internalResponse’s status is not 303, request’s body is non-null, and request’s body’s source is null, then
    //     return a network error.
    if (internal_response->status() != 303
        && !request->body().has<Empty>()
        && !request->body().get<Infrastructure::FetchBody>().source().has_value()) {
        return Infrastructure::Response::network_error("Request has body but no body source"_string);
    }

    // 12. If one of the following is true
    if (
        // - internalResponse’s status is 301 or 302 and request’s method is `POST`
        ((internal_response->status() == 301 || internal_response->status() == 302) && request->method() == "POST"sv)
        // - internalResponse’s status is 303 and request’s method is not `GET` or `HEAD`
        || (internal_response->status() == 303 && !(request->method() == "GET"sv || request->method() == "HEAD"sv))
        // then:
    ) {
        // 1. Set request’s method to `GET` and request’s body to null.
        request->set_method("GET"sv);
        request->set_body({});
        remove_content_length_override(request);

        static constexpr Array request_body_header_names {
            "Content-Encoding"sv,
            "Content-Language"sv,
            "Content-Location"sv,
            "Content-Type"sv
        };
        // 2. For each headerName of request-body-header name, delete headerName from request’s header list.
        for (auto header_name : request_body_header_names.span())
            request->header_list()->delete_(header_name);
    }

    // 13. If request’s current URL’s origin is not same origin with locationURL’s origin, then for each headerName of
    //     CORS non-wildcard request-header name, delete headerName from request’s header list.
    // NOTE: I.e., the moment another origin is seen after the initial request, the `Authorization` header is removed.
    if (!request->current_url().origin().is_same_origin(location_url.origin())) {
        static constexpr Array cors_non_wildcard_request_header_names {
            "Authorization"sv
        };
        for (auto header_name : cors_non_wildcard_request_header_names)
            request->header_list()->delete_(header_name);
    }

    // 14. If request’s body is non-null, then set request’s body to the body of the result of safely extracting
    //     request’s body’s source.
    // NOTE: request’s body’s source’s nullity has already been checked.
    if (!request->body().has<Empty>()) {
        auto source = *request->body().get<Infrastructure::FetchBody>().source();
        request->set_body(Infrastructure::FetchBody::from_bytes(source));
    }

    // 15. Let timingInfo be fetchParams’s timing info.
    auto timing_info = fetch_params.timing_info();

    // 16. Set timingInfo’s redirect end time and post-redirect start time to the coarsened shared current time given
    //     fetchParams’s cross-origin isolated capability.
    auto now = HighResolutionTime::coarsened_shared_current_time(fetch_params.cross_origin_isolated_capability());
    timing_info->set_redirect_end_time(now);
    timing_info->set_post_redirect_start_time(now);

    // 17. If timingInfo’s redirect start time is 0, then set timingInfo’s redirect start time to timingInfo’s start
    //     time.
    if (timing_info->redirect_start_time() == 0)
        timing_info->set_redirect_start_time(timing_info->start_time());

    // 18. Append locationURL to request’s URL list.
    request->url_list().append(location_url);
    request->set_redirected_by_extension(internal_response->redirected_by_extension());

    // 19. Invoke set request’s referrer policy on redirect on request and internalResponse.
    ReferrerPolicy::set_request_referrer_policy_on_redirect(request, internal_response);

    // 20. Let recursive be true.
    auto recursive = Recursive::Yes;

    // 21. If request’s redirect mode is "manual", then:
    if (request->redirect_mode() == Infrastructure::Request::RedirectMode::Manual) {
        // 1. Assert: request’s mode is "navigate".
        VERIFY(request->mode() == Infrastructure::Request::Mode::Navigate);

        // 2. Set recursive to false.
        recursive = Recursive::No;
    }

    return recursive;
}

// https://fetch.spec.whatwg.org/#concept-http-redirect-fetch
// NB: This is HTTP-redirect fetch for a redirect the engine follows.
NonnullRefPtr<PendingResponse> http_redirect_fetch(Infrastructure::FetchParams const& fetch_params, Infrastructure::Response& response)
{
    auto steps = prepare_redirect_hop(fetch_params, response);
    if (auto const* returned_response = steps.get_pointer<NonnullRefPtr<Infrastructure::Response>>())
        return PendingResponse::create(fetch_params, *returned_response);
    VERIFY(steps.get<Recursive>() == Recursive::Yes);

    // 22. Return the result of running main fetch given fetchParams and recursive.
    auto request = fetch_params.request();
    auto& engine_record = *fetch_params.engine_record();
    return recursive_main_fetch(fetch_params, engine_violation_reporter(engine_record, request), engine_record.known_hsts_host_provider());
}

// https://fetch.spec.whatwg.org/#concept-http-network-or-cache-fetch
static void continue_http_network_or_cache_fetch_after_authentication(Infrastructure::FetchParams const& fetch_params, NonnullRefPtr<PendingResponse> inner_pending_response, NonnullRefPtr<PendingResponse> returned_pending_response, IsAuthenticationFetch is_authentication_fetch, IsNewConnectionFetch is_new_connection_fetch)
{
    auto request = fetch_params.request();

    inner_pending_response->when_loaded([fetch_params = NonnullRefPtr { fetch_params }, request, returned_pending_response, is_authentication_fetch, is_new_connection_fetch](NonnullRefPtr<Infrastructure::Response> response) {
        dbgln_if(WEB_FETCH_DEBUG, "Fetch: Running 'HTTP network-or-cache fetch' inner_pending_response load callback");
        // 16. If response’s status is 407, then:
        if (response->status() == 407) {
            // 1. If request’s traversable for user prompts is "no-traversable", then return a network error.
            if (request->traversable_for_user_prompts().has<Infrastructure::Request::TraversableForUserPrompts>()
                && request->traversable_for_user_prompts().get<Infrastructure::Request::TraversableForUserPrompts>() == Infrastructure::Request::TraversableForUserPrompts::NoTraversable) {
                returned_pending_response->resolve(Infrastructure::Response::network_error("Request requires proxy authentication but has 'no-window' set"_string));
                return;
            }

            // 2. Needs testing: multiple `Proxy-Authenticate` headers, missing, parsing issues.
            // (Red box in the spec, no-op)

            // 3. If fetchParams is canceled, then return the appropriate network error for fetchParams.
            if (fetch_params->is_canceled()) {
                returned_pending_response->resolve(Infrastructure::Response::appropriate_network_error(*fetch_params));
                return;
            }

            // FIXME: 4. Prompt the end user as appropriate in request’s window and store the result as a
            //           proxy-authentication entry.
            // NOTE: Remaining details surrounding proxy authentication are defined by HTTP.

            // FIXME: 5. Set response to the result of running HTTP-network-or-cache fetch given fetchParams.
            // (Doing this without step 4 would potentially lead to an infinite request cycle.)
        }

        auto inner_pending_response = PendingResponse::create(*fetch_params, *response);

        // 17. If all of the following are true
        if (
            // - response’s status is 421
            response->status() == 421
            // - isNewConnectionFetch is false
            && is_new_connection_fetch == IsNewConnectionFetch::No
            // - request’s body is null, or request’s body is non-null and request’s body’s source is non-null
            && (request->body().has<Empty>() || request->body().get<Infrastructure::FetchBody>().source().has_value())
            // then:
        ) {
            // 1. If fetchParams is canceled, then return the appropriate network error for fetchParams.
            if (fetch_params->is_canceled()) {
                returned_pending_response->resolve(Infrastructure::Response::appropriate_network_error(*fetch_params));
                return;
            }
            // 2. Set response to the result of running HTTP-network-or-cache fetch given fetchParams,
            //    isAuthenticationFetch, and true.
            inner_pending_response = http_network_or_cache_fetch(*fetch_params, is_authentication_fetch, IsNewConnectionFetch::Yes);
        }

        inner_pending_response->when_loaded([fetch_params, returned_pending_response, is_authentication_fetch](NonnullRefPtr<Infrastructure::Response> response) {
            // 18. If isAuthenticationFetch is true, then create an authentication entry for request and the given
            //     realm.
            // AD-HOC: The Hub process creates the entry, and only for credentials that the server accepted. An entry
            //         whose credentials the request sent exists already.
            if (is_authentication_fetch == IsAuthenticationFetch::Yes && !response->is_network_error() && !first_is_one_of(response->status(), 401, 407, 421)) {
                auto request = fetch_params->request();
                if (auto const* url_credentials = request->authentication().get_pointer<Infrastructure::Request::URLCredentials>())
                    fetch_params->engine_record()->authentication_entries().store_url_credentials(*fetch_params, request->current_url(), url_credentials->realm);
            }

            returned_pending_response->resolve(response);
        });
    });
}

static bool prepare_the_request_body_for_an_authentication_fetch(Infrastructure::FetchParams const& fetch_params, Infrastructure::Response const& response, PendingResponse& returned_pending_response)
{
    auto request = fetch_params.request();

    if (!request->body().has<Empty>()) {
        // 1. If request’s body’s source is null, then return a network error.
        auto source = request->body().get<Infrastructure::FetchBody>().source();
        if (!source.has_value()) {
            fetch_params.discard_response_body(response);
            returned_pending_response.resolve(Infrastructure::Response::network_error("Request has body but no body source"_string));
            return false;
        }

        // 2. Set request’s body to the body of the result of safely extracting request’s body’s source.
        request->set_body(Infrastructure::FetchBody::from_bytes(*source));
    }
    return true;
}

static bool may_ask_for_credentials(Infrastructure::Request const& request)
{
    if (!request.traversable_for_user_prompts().has<HTML::CrossProcessId>())
        return false;

    if (!request.prompts_for_credentials())
        return false;

    // AD-HOC: A request that may outlive the document that made it does not prompt, as the prompt would show over
    //         whatever the tab shows by then.
    if (request.keepalive())
        return false;

    // AD-HOC: An image of another origin than that of the top-level document does not prompt. A page that lets its
    //         users name the images it shows would let them ask its visitors to sign in.
    if (request.destination() == Infrastructure::Request::Destination::Image) {
        auto const& client = request.client_snapshot();
        if (!client)
            return false;
        auto const& environment = client->environment;
        auto top_level_origin = environment.top_level_origin.has_value() ? *environment.top_level_origin : environment.top_level_creation_url->origin();
        if (!request.current_url().origin().is_same_origin(top_level_origin))
            return false;
    }

    return true;
}

static bool prompts_the_end_user_for_credentials(Infrastructure::Request const& request)
{
    // NB: Navigating prompts for the request of a navigation. An object or an embed element fetches a request whose
    //     mode is "navigate" too, which is not of a navigation.
    if (request.observed_navigation().has_value())
        return false;

    return may_ask_for_credentials(request);
}

static NonnullRefPtr<Infrastructure::Response> response_of_a_stopped_fetch(Infrastructure::FetchParams const& fetch_params, String message)
{
    if (fetch_params.is_canceled())
        return Infrastructure::Response::appropriate_network_error(fetch_params);
    return Infrastructure::Response::network_error(move(message));
}

namespace {

struct PromptForCredentials : RefCounted<PromptForCredentials> {
    bool is_closed { false };
};

}

static void prompt_the_end_user_for_credentials(Infrastructure::FetchParams const& fetch_params, NonnullRefPtr<Infrastructure::Response> response, NonnullRefPtr<PendingResponse> returned_pending_response, IsAuthenticationFetch is_authentication_fetch, IsNewConnectionFetch is_new_connection_fetch, ByteString realm, Vector<u64> sent_entry_ids)
{
    NonnullRefPtr engine_record = *fetch_params.engine_record();
    if (engine_record->is_stopped()) {
        fetch_params.discard_response_body(*response);
        returned_pending_response->resolve(response_of_a_stopped_fetch(fetch_params, "The fetch was stopped before it prompted for credentials"_string));
        return;
    }

    auto prompt = make_ref_counted<PromptForCredentials>();
    auto close_the_prompt = engine_record->authentication_entries().prompt(fetch_params, fetch_params.request()->current_url(), realm, [fetch_params = NonnullRefPtr { fetch_params }, engine_record, response, returned_pending_response, is_authentication_fetch, is_new_connection_fetch, sent_entry_ids = move(sent_entry_ids), prompt](Optional<u64> entry_id) mutable {
        if (exchange(prompt->is_closed, true))
            return;
        engine_record->did_stop_waiting_for_credentials();

        engine_record->defer([fetch_params = move(fetch_params), engine_record, response = move(response), returned_pending_response = move(returned_pending_response), is_authentication_fetch, is_new_connection_fetch, sent_entry_ids = move(sent_entry_ids), entry_id]() mutable {
            if (engine_record->is_stopped()) {
                fetch_params->discard_response_body(*response);
                returned_pending_response->resolve(response_of_a_stopped_fetch(*fetch_params, "The fetch was stopped while it waited for credentials"_string));
                return;
            }
            if (!entry_id.has_value()) {
                continue_http_network_or_cache_fetch_after_authentication(*fetch_params, PendingResponse::create(*fetch_params, response), returned_pending_response, is_authentication_fetch, is_new_connection_fetch);
                return;
            }
            fetch_params->request()->set_authentication(Infrastructure::Request::AuthenticationEntry { *entry_id, move(sent_entry_ids) });

            fetch_params->discard_response_body(*response);
            continue_http_network_or_cache_fetch_after_authentication(*fetch_params, http_network_or_cache_fetch(*fetch_params, IsAuthenticationFetch::Yes), returned_pending_response, is_authentication_fetch, is_new_connection_fetch);
        });
    });

    // NB: The steps may have run already.
    if (prompt->is_closed)
        return;
    engine_record->wait_for_credentials([fetch_params = NonnullRefPtr { fetch_params }, response, returned_pending_response, prompt, close_the_prompt = move(close_the_prompt)] {
        prompt->is_closed = true;
        close_the_prompt();
        fetch_params->discard_response_body(*response);
        returned_pending_response->resolve(response_of_a_stopped_fetch(*fetch_params, "The fetch was stopped while it waited for credentials"_string));
    });
}

static void continue_http_network_or_cache_fetch_without_credentials(Infrastructure::FetchParams const& fetch_params, NonnullRefPtr<Infrastructure::Response> response, NonnullRefPtr<PendingResponse> returned_pending_response, IsAuthenticationFetch is_authentication_fetch, IsNewConnectionFetch is_new_connection_fetch, Optional<ByteString> realm_to_prompt_for = {}, Vector<u64> sent_entry_ids = {})
{
    if (realm_to_prompt_for.has_value() && !prompts_the_end_user_for_credentials(fetch_params.request()))
        realm_to_prompt_for.clear();

    // AD-HOC: Fetch has no step that runs the WebDriver BiDi auth required steps, which run here, before the end user
    //         is prompted.
    if (fetch_params.request()->traversable_for_user_prompts().has<HTML::CrossProcessId>()) {
        if (can_wait_at_network_phase(fetch_params, Engine::NetworkPhase::AuthRequired)) {
            wait_at_network_phase(fetch_params, Engine::NetworkPhase::AuthRequired, response, nullptr, [fetch_params = NonnullRefPtr { fetch_params }, returned_pending_response, is_authentication_fetch, is_new_connection_fetch, realm_to_prompt_for = move(realm_to_prompt_for), sent_entry_ids = move(sent_entry_ids)](Engine::NetworkDecision const& decision, RefPtr<Infrastructure::Response> continued_response) mutable {
                if (decision.has<Engine::Authenticate>()) {
                    fetch_params->request()->set_authentication({});
                    fetch_params->discard_response_body(*continued_response);
                    auto pending_response = http_network_or_cache_fetch(*fetch_params, IsAuthenticationFetch::Yes);
                    pending_response->when_loaded([returned_pending_response](NonnullRefPtr<Infrastructure::Response> response) { returned_pending_response->resolve(response); });
                } else if (decision.has<Engine::CancelAuthentication>() || decision.has<Engine::FailFetch>() || decision.has<Engine::ProvideResponse>()) {
                    fetch_params->request()->set_authentication(Infrastructure::Request::ChallengeHandled {});
                    returned_pending_response->resolve(*continued_response);
                } else if (auto challenge = continued_response->status() == 401 ? HTTP::find_a_challenge_for_credentials(continued_response->header_list()) : OptionalNone {}; realm_to_prompt_for.has_value() && challenge.has_value()) {
                    // NB: The client may have changed the response, and so its challenge.
                    prompt_the_end_user_for_credentials(*fetch_params, *continued_response, returned_pending_response, is_authentication_fetch, is_new_connection_fetch, challenge->realm.value_or({}), move(sent_entry_ids));
                } else {
                    continue_http_network_or_cache_fetch_after_authentication(*fetch_params, PendingResponse::create(*fetch_params, *continued_response), returned_pending_response, is_authentication_fetch, is_new_connection_fetch);
                }
            });
            return;
        }
        report_network_phase(fetch_params, Engine::NetworkPhase::AuthRequired, response.ptr());
    }

    if (realm_to_prompt_for.has_value()) {
        prompt_the_end_user_for_credentials(fetch_params, response, returned_pending_response, is_authentication_fetch, is_new_connection_fetch, realm_to_prompt_for.release_value(), move(sent_entry_ids));
        return;
    }
    continue_http_network_or_cache_fetch_after_authentication(fetch_params, PendingResponse::create(fetch_params, response), returned_pending_response, is_authentication_fetch, is_new_connection_fetch);
}

// https://fetch.spec.whatwg.org/#concept-http-network-or-cache-fetch
static void process_http_network_or_cache_response(Infrastructure::FetchParams const& fetch_params, NonnullRefPtr<Infrastructure::Request> http_request, NonnullRefPtr<Infrastructure::Response> response, NonnullRefPtr<PendingResponse> returned_pending_response, IsAuthenticationFetch is_authentication_fetch, IsNewConnectionFetch is_new_connection_fetch, HTTP::Cookie::IncludeCredentials include_credentials)
{
    auto request = fetch_params.request();
    // 13. If httpRequest’s header list contains `Range`, then set response’s range-requested flag.
    if (http_request->header_list()->contains("Range"sv))
        response->set_range_requested(true);

    // 14. Set response’s request-includes-credentials to includeCredentials.
    response->set_request_includes_credentials(include_credentials == HTTP::Cookie::IncludeCredentials::Yes);

    // 15. If response’s status is 401, httpRequest’s response tainting is not "cors", includeCredentials is true,
    //     and request’s traversable for user prompts is a traversable navigable:
    // AD-HOC: Only prompting needs a traversable, and a request whose response tainting is "cors" authenticates too. A
    //         request sends the credentials of its URL for a challenge, whatever its use-URL-credentials flag is, then
    //         those of the authentication entry for the realm, and then prompts the end user. Navigating prompts for a
    //         navigation request.
    if (response->status() == 401
        && HTTP::has_a_challenge_for_credentials(response->header_list())
        && include_credentials == HTTP::Cookie::IncludeCredentials::Yes) {
        // 1. Needs testing: multiple `WWW-Authenticate` headers, missing, parsing issues.
        // (Red box in the spec, no-op)

        // 2. If request’s body is non-null, then:
        if (!prepare_the_request_body_for_an_authentication_fetch(fetch_params, *response, *returned_pending_response))
            return;

        auto authentication = request->authentication();

        // AD-HOC: A request with an `Authorization` header of its own sends no other credentials, as an authentication
        //         entry would not replace the header. Neither does a request that is challenged with no scheme that
        //         credentials are sent for.
        auto challenge = HTTP::find_a_challenge_for_credentials(response->header_list());
        if (!challenge.has_value() || (authentication.has<Empty>() && http_request->header_list()->contains("Authorization"sv))) {
            request->set_authentication(Infrastructure::Request::ChallengeHandled {});
            continue_http_network_or_cache_fetch_without_credentials(fetch_params, response, returned_pending_response, is_authentication_fetch, is_new_connection_fetch);
            return;
        }
        auto realm = challenge->realm.value_or({});

        // 3. If request’s use-URL-credentials flag is unset or isAuthenticationFetch is true, then:
        if (!authentication.has<Empty>() || !request->current_url().includes_credentials()) {
            // 1. If fetchParams is canceled, then return the appropriate network error for fetchParams.
            if (fetch_params.is_canceled()) {
                fetch_params.discard_response_body(*response);
                returned_pending_response->resolve(Infrastructure::Response::appropriate_network_error(fetch_params));
                return;
            }

            // 2. Let username and password be the result of prompting the end user for a username and password,
            //    respectively, in request’s traversable for user prompts.
            // 3. Set the username given request’s current URL and username.
            // 4. Set the password given request’s current URL and password.
            // AD-HOC: The Hub process holds the credentials that the end user gives, as an authentication entry. The
            //         request names the entry it sends, in place of having the credentials in its current URL.

            Vector<u64> sent_entry_ids;
            if (auto const* entry = authentication.get_pointer<Infrastructure::Request::AuthenticationEntry>()) {
                sent_entry_ids = entry->previously_sent_ids;
                sent_entry_ids.append(entry->id);
            }

            NonnullRefPtr engine_record = *fetch_params.engine_record();
            engine_record->authentication_entries().look_up(fetch_params, request->current_url(), realm, [fetch_params = NonnullRefPtr { fetch_params }, engine_record, response, returned_pending_response, is_authentication_fetch, is_new_connection_fetch, realm, sent_entry_ids = move(sent_entry_ids)](Optional<u64> entry_id) mutable {
                engine_record->defer([fetch_params = move(fetch_params), engine_record, response = move(response), returned_pending_response = move(returned_pending_response), is_authentication_fetch, is_new_connection_fetch, realm = move(realm), sent_entry_ids = move(sent_entry_ids), entry_id]() mutable {
                    if (engine_record->is_stopped()) {
                        fetch_params->discard_response_body(*response);
                        returned_pending_response->resolve(response_of_a_stopped_fetch(*fetch_params, "The fetch was stopped while it looked up an authentication entry"_string));
                        return;
                    }
                    if (!entry_id.has_value()) {
                        continue_http_network_or_cache_fetch_without_credentials(*fetch_params, response, returned_pending_response, is_authentication_fetch, is_new_connection_fetch, move(realm), move(sent_entry_ids));
                        return;
                    }
                    // NB: A server whose challenges alternate between realms gets the credentials of each entry once.
                    if (sent_entry_ids.contains_slow(*entry_id)) {
                        continue_http_network_or_cache_fetch_without_credentials(*fetch_params, response, returned_pending_response, is_authentication_fetch, is_new_connection_fetch);
                        return;
                    }
                    fetch_params->request()->set_authentication(Infrastructure::Request::AuthenticationEntry { *entry_id, move(sent_entry_ids) });

                    // 4. Set response to the result of running HTTP-network-or-cache fetch given fetchParams and true.
                    fetch_params->discard_response_body(*response);
                    continue_http_network_or_cache_fetch_after_authentication(*fetch_params, http_network_or_cache_fetch(*fetch_params, IsAuthenticationFetch::Yes), returned_pending_response, is_authentication_fetch, is_new_connection_fetch);
                });
            });
            return;
        }

        request->set_authentication(Infrastructure::Request::URLCredentials { move(realm) });

        // 4. Set response to the result of running HTTP-network-or-cache fetch given fetchParams and true.
        fetch_params.discard_response_body(*response);
        continue_http_network_or_cache_fetch_after_authentication(fetch_params, http_network_or_cache_fetch(fetch_params, IsAuthenticationFetch::Yes), returned_pending_response, is_authentication_fetch, is_new_connection_fetch);
        return;
    }

    continue_http_network_or_cache_fetch_after_authentication(fetch_params, PendingResponse::create(fetch_params, *response), returned_pending_response, is_authentication_fetch, is_new_connection_fetch);
}

static NonnullRefPtr<PendingResponse> continue_http_network_or_cache_fetch(Infrastructure::FetchParams const&, NonnullRefPtr<Infrastructure::FetchParams const> http_fetch_params, RefPtr<Infrastructure::Response> response, RefPtr<Infrastructure::Response> stored_response, Optional<Utf16String> http_cache, IsAuthenticationFetch, IsNewConnectionFetch, HTTP::Cookie::IncludeCredentials);

// https://fetch.spec.whatwg.org/#concept-http-network-or-cache-fetch
NonnullRefPtr<PendingResponse> http_network_or_cache_fetch(Infrastructure::FetchParams const& fetch_params, IsAuthenticationFetch is_authentication_fetch, IsNewConnectionFetch is_new_connection_fetch)
{
    dbgln_if(WEB_FETCH_DEBUG, "Fetch: Running 'HTTP-network-or-cache fetch' with: fetch_params @ {}, is_authentication_fetch = {}, is_new_connection_fetch = {}",
        &fetch_params, is_authentication_fetch == IsAuthenticationFetch::Yes ? "Yes"sv : "No"sv, is_new_connection_fetch == IsNewConnectionFetch::Yes ? "Yes"sv : "No"sv);

    // 1. Let request be fetchParams’s request.
    auto request = fetch_params.request();

    // NB: The request goes on with the same ID after a redirect, which it follows as the same request. The clones of the
    //     request that go out have it too.
    while (request->redirect_chain_id() == 0)
        request->set_redirect_chain_id(get_random<u64>());

    // AD-HOC: The credentials that a request sent for a challenge were for the URL it had then. Navigating selects the
    //         authentication entry for the fetch that follows its prompt. A fetch on a new connection is for the same
    //         URL as the fetch before it, and sends the same authentication entry.
    if (is_authentication_fetch == IsAuthenticationFetch::No) {
        auto const* entry = request->authentication().get_pointer<Infrastructure::Request::AuthenticationEntryForURL>();
        auto sends_the_same_entry = is_new_connection_fetch == IsNewConnectionFetch::Yes
            && request->authentication().has<Infrastructure::Request::AuthenticationEntry>();
        if (entry && entry->url_without_fragment == request->current_url().serialize(URL::ExcludeFragment::Yes)) {
            request->set_authentication(Infrastructure::Request::AuthenticationEntry { entry->id, {} });
        } else if (!sends_the_same_entry) {
            request->set_authentication({});
        }
    }

    // AD-HOC: Fetch has no step that runs the WebDriver BiDi cache behavior steps, so they run here. Their "bypass",
    //         which network.setCacheBehavior leaves to the implementation, sets the request's cache mode to "no-store".
    if (webdriver_bidi_bypasses_cache(fetch_params))
        request->set_cache_mode(HTTP::CacheMode::NoStore);

    // 2. Let httpFetchParams be null.
    RefPtr<Infrastructure::FetchParams const> http_fetch_params;

    // 3. Let httpRequest be null.
    RefPtr<Infrastructure::Request> http_request;

    // 4. Let response be null.
    RefPtr<Infrastructure::Response> response;

    // 5. Let storedResponse be null.
    RefPtr<Infrastructure::Response> stored_response;

    // 6. Let httpCache be null.
    Optional<Utf16String> http_cache;

    // 7. Let the revalidatingFlag be unset.

    auto include_credentials = HTTP::Cookie::IncludeCredentials::No;

    // 8. Run these steps, but abort when fetchParams is canceled:
    {
        // 1. If request’s traversable for user prompts is "no-traversable" and request’s redirect mode is "error",
        //    then set httpFetchParams to fetchParams and httpRequest to request.
        // AD-HOC: A request without a traversable is fetched again for a challenge too, if it has credentials to
        //         send. That fetch needs the headers that request had before this one added its own.
        if (request->traversable_for_user_prompts().has<Infrastructure::Request::TraversableForUserPrompts>()
            && request->traversable_for_user_prompts().get<Infrastructure::Request::TraversableForUserPrompts>() == Infrastructure::Request::TraversableForUserPrompts::NoTraversable
            && request->redirect_mode() == Infrastructure::Request::RedirectMode::Error
            && request->credentials_mode() == Infrastructure::Request::CredentialsMode::Omit) {
            http_fetch_params = fetch_params;
            http_request = request;
        }
        // 2. Otherwise:
        else {
            // 1. Set httpRequest to a clone of request.
            // NOTE: Implementations are encouraged to avoid teeing request’s body’s stream when request’s body’s
            //       source is null as only a single body is needed in that case. E.g., when request’s body’s source
            //       is null, redirects and authentication will end up failing the fetch.
            http_request = request->clone();

            // 2. Set httpFetchParams to a copy of fetchParams.
            auto new_http_fetch_params = Infrastructure::FetchParams::copy(fetch_params);
            // 3. Set httpFetchParams’s request to httpRequest.
            new_http_fetch_params->set_request(*http_request);
            http_fetch_params = new_http_fetch_params;
        }

        // 3. Let includeCredentials be true if one of
        if (
            // - request’s credentials mode is "include"
            request->credentials_mode() == Infrastructure::Request::CredentialsMode::Include
            // - request’s credentials mode is "same-origin" and request’s response tainting is "basic"
            || (request->credentials_mode() == Infrastructure::Request::CredentialsMode::SameOrigin
                && request->response_tainting() == Infrastructure::Request::ResponseTainting::Basic)
            // is true; otherwise false.
        ) {
            include_credentials = HTTP::Cookie::IncludeCredentials::Yes;
        } else {
            include_credentials = HTTP::Cookie::IncludeCredentials::No;
        }

        // 4. If Cross-Origin-Embedder-Policy allows credentials with request returns false, then set
        //    includeCredentials to false.
        if (!request->cross_origin_embedder_policy_allows_credentials())
            include_credentials = HTTP::Cookie::IncludeCredentials::No;

        // 5. Let contentLength be httpRequest’s body’s length, if httpRequest’s body is non-null; otherwise null.
        auto content_length = http_request->body().has<Infrastructure::FetchBody>()
            ? http_request->body().get<Infrastructure::FetchBody>().length()
            : Optional<u64> {};

        // 6. Let contentLengthHeaderValue be null.
        Optional<ByteString> content_length_header_value;

        // 7. If httpRequest’s body is null and httpRequest’s method is `POST` or `PUT`, then set
        //    contentLengthHeaderValue to `0`.
        if (http_request->body().has<Empty>() && http_request->method().is_one_of("POST"sv, "PUT"sv))
            content_length_header_value = "0"sv;

        // 8. If contentLength is non-null, then set contentLengthHeaderValue to contentLength, serialized and
        //    isomorphic encoded.
        if (content_length.has_value())
            content_length_header_value = ByteString::number(*content_length);

        // 9. If contentLengthHeaderValue is non-null, then append (`Content-Length`, contentLengthHeaderValue) to
        //    httpRequest’s header list.
        if (content_length_header_value.has_value())
            http_request->header_list()->append({ "Content-Length"sv, content_length_header_value.release_value() });

        // 10. If contentLength is non-null and httpRequest’s keepalive is true, then:
        if (content_length.has_value() && http_request->keepalive()) {
            // 1. Let inflightKeepaliveBytes be 0.
            // 2. Let group be httpRequest’s client’s fetch group.
            // 3. Let inflightRecords be the set of fetch records in group whose request’s keepalive is true and done flag is unset.
            // 4. For each fetchRecord of inflightRecords:
            //     1. Let inflightRequest be fetchRecord’s request.
            //     2. Increment inflightKeepaliveBytes by inflightRequest’s body’s length.
            // AD-HOC: The sum is read from the fetch group's keepalive quota accountant, since a request's fetch record
            //         can be collected before its done flag is set.
            auto inflight_keep_alive_bytes = http_request->client_snapshot()->keepalive_quota_accountant->in_flight_byte_count();

            // 5. If the sum of contentLength and inflightKeepaliveBytes is greater than 64 kibibytes, then return a network error.
            if ((content_length.value() + inflight_keep_alive_bytes) > keepalive_maximum_size)
                return PendingResponse::create(fetch_params, Infrastructure::Response::network_error("Keepalive request exceeded maximum allowed size of 64 KiB"_string));

            // NOTE: The above limit ensures that requests that are allowed to outlive the environment settings object
            //       and contain a body, have a bounded size and are not allowed to stay alive indefinitely.
        }

        // 11. If httpRequest’s referrer is a URL, then:
        if (auto const* referrer_url = http_request->referrer().get_pointer<URL::URL>()) {
            // 1. Let referrerValue be httpRequest’s referrer, serialized and isomorphic encoded.
            auto referrer_value = TextCodec::isomorphic_encode(referrer_url->serialize());

            // 2. Append (`Referer`, referrerValue) to httpRequest’s header list.
            http_request->header_list()->append({ "Referer"sv, move(referrer_value) });
        }

        // 12. Append a request `Origin` header for httpRequest.
        http_request->add_origin_header();

        // 13. Append the Fetch metadata headers for httpRequest.
        append_fetch_metadata_headers_for_request(*http_request);

        // 14. If httpRequest’s initiator is "prefetch", then set a structured field value
        //     given (`Sec-Purpose`, the token prefetch) in httpRequest’s header list.
        if (http_request->initiator() == Infrastructure::Request::Initiator::Prefetch)
            http_request->header_list()->set({ "Sec-Purpose"sv, "prefetch"sv });

        // 15. If httpRequest’s header list does not contain `User-Agent`, then user agents should:
        if (!http_request->header_list()->contains("User-Agent"sv)) {
            // 1. Let userAgent be httpRequest’s client’s environment default `User-Agent` value.
            // FIXME: Honor WebDriver BiDi emulated User-Agent.
            auto user_agent = Infrastructure::default_user_agent_value(fetch_params.loader_config(), *http_request).to_byte_string();

            // 2. Append (`User-Agent`, userAgent) to httpRequest’s header list.
            http_request->header_list()->append({ "User-Agent"sv, move(user_agent) });
        }

        // 16. If httpRequest’s cache mode is "default" and httpRequest’s header list contains `If-Modified-Since`,
        //     `If-None-Match`, `If-Unmodified-Since`, `If-Match`, or `If-Range`, then set httpRequest’s cache mode to
        //     "no-store".
        if (http_request->cache_mode() == HTTP::CacheMode::Default
            && (http_request->header_list()->contains("If-Modified-Since"sv)
                || http_request->header_list()->contains("If-None-Match"sv)
                || http_request->header_list()->contains("If-Unmodified-Since"sv)
                || http_request->header_list()->contains("If-Match"sv)
                || http_request->header_list()->contains("If-Range"sv))) {
            http_request->set_cache_mode(HTTP::CacheMode::NoStore);
        }

        // AD-HOC: While a document loads after a navigation that bypassed the HTTP cache, or one that used the cache
        //         without revalidation, the requests it makes without a cache mode of their own do the same, as do its
        //         child navigables' navigations (see create navigation params by fetching).
        if (http_request->cache_mode() == HTTP::CacheMode::Default && http_request->mode() != Infrastructure::Request::Mode::Navigate) {
            if (auto const& client_snapshot = http_request->client_snapshot())
                http_request->set_cache_mode(client_snapshot->cache_mode_while_loading);
        }

        // 17. If httpRequest’s cache mode is "no-cache", httpRequest’s prevent no-cache cache-control header
        //     modification flag is unset, and httpRequest’s header list does not contain `Cache-Control`, then append
        //     (`Cache-Control`, `max-age=0`) to httpRequest’s header list.
        if (http_request->cache_mode() == HTTP::CacheMode::NoCache
            && !http_request->prevent_no_cache_cache_control_header_modification()
            && !http_request->header_list()->contains("Cache-Control"sv)) {
            http_request->header_list()->append({ "Cache-Control"sv, "max-age=0"sv });
        }

        // 18. If httpRequest’s cache mode is "no-store" or "reload", then:
        if (http_request->cache_mode() == HTTP::CacheMode::NoStore
            || http_request->cache_mode() == HTTP::CacheMode::Reload) {
            // 1. If httpRequest’s header list does not contain `Pragma`, then append (`Pragma`, `no-cache`) to
            //    httpRequest’s header list.
            if (!http_request->header_list()->contains("Pragma"sv))
                http_request->header_list()->append({ "Pragma"sv, "no-cache"sv });

            // 2. If httpRequest’s header list does not contain `Cache-Control`, then append
            //    (`Cache-Control`, `no-cache`) to httpRequest’s header list.
            if (!http_request->header_list()->contains("Cache-Control"sv))
                http_request->header_list()->append({ "Cache-Control"sv, "no-cache"sv });
        }

        // 19. If httpRequest’s header list contains `Range`, then append (`Accept-Encoding`, `identity`) to
        //     httpRequest’s header list.
        // NOTE: This avoids a failure when handling content codings with a part of an encoded response.
        //       Additionally, many servers mistakenly ignore `Range` headers if a non-identity encoding is accepted.
        if (http_request->header_list()->contains("Range"sv))
            http_request->header_list()->append({ "Accept-Encoding"sv, "identity"sv });

        // 20. Modify httpRequest’s header list per HTTP. Do not append a given header if httpRequest’s header list
        //     contains that header’s name.
        // NOTE: It would be great if we could make this more normative somehow. At this point headers such as
        //       `Accept-Encoding`, `Connection`, `DNT`, and `Host`, are to be appended if necessary.
        //     `Accept`, `Accept-Charset`, and `Accept-Language` must not be included at this point.
        // NOTE: `Accept` and `Accept-Language` are already included (unless fetch() is used, which does not include
        //       the latter by default), and `Accept-Charset` is a waste of bytes. See HTTP header layer division for
        //       more details.
        //
        // https://w3c.github.io/gpc/#the-sec-gpc-header-field-for-http-requests
        if (fetch_params.loader_config().enable_global_privacy_control && !http_request->header_list()->contains("Sec-GPC"sv))
            http_request->header_list()->append({ "Sec-GPC"sv, "1"sv });

        append_user_agent_client_hints_for_request(*http_request);

        // 21. If includeCredentials is true, then:
        if (include_credentials == HTTP::Cookie::IncludeCredentials::Yes) {
            // 1. If the user agent is not configured to block cookies for httpRequest (see section 7 of [COOKIES]),
            //    then:
            //     1. Let cookies be the result of running the "cookie-string" algorithm (see section 5.4 of [COOKIES])
            //        with the user agent’s cookie store and httpRequest’s current URL.
            //     2. If cookies is not the empty string, then append (`Cookie`, cookies) to httpRequest’s header list.
            // NB: HTTP cookies are attached by RequestServer.

            // 2. If httpRequest’s header list does not contain `Authorization`, then:
            if (!http_request->header_list()->contains("Authorization"sv)) {
                // 1. Let authorizationValue be null.
                auto authorization_value = Optional<ByteString> {};

                // 2. If there’s an authentication entry for httpRequest and either httpRequest’s use-URL-credentials
                //    flag is unset or httpRequest’s current URL does not include credentials, then set
                //    authorizationValue to authentication entry.
                // NB: RequestServer appends the `Authorization` value of an authentication entry, as it does the
                //     cookies of the request.
                // AD-HOC: An entry only replaces the credentials of the URL once the server has rejected them.

                // 3. Otherwise, if httpRequest’s current URL does include credentials and isAuthenticationFetch is
                //    true, set authorizationValue to httpRequest’s current URL, converted to an `Authorization` value.
                if (http_request->current_url().includes_credentials() && http_request->authentication().has<Infrastructure::Request::URLCredentials>()) {
                    auto const& url = http_request->current_url();
                    auto username = URL::percent_decode(url.username());
                    auto password = URL::percent_decode(url.password());
                    // NB: The spec leaves this conversion undefined. Use the `Basic` scheme, as per RFC 7617.
                    authorization_value = HTTP::basic_authorization(username.bytes(), password.bytes());
                }

                // 4. If authorizationValue is non-null, then append (`Authorization`, authorizationValue) to
                //    httpRequest’s header list.
                if (authorization_value.has_value())
                    http_request->header_list()->append({ "Authorization"sv, authorization_value.release_value() });
            }
        }

        // FIXME: 22. If there’s a proxy-authentication entry, use it as appropriate.
        // NOTE: This intentionally does not depend on httpRequest’s credentials mode.

        apply_generated_header_overrides(*http_request);

        // 23. Run the WebDriver BiDi before request sent steps with request.
        // AD-HOC: Their update of the request's headers applies to httpRequest, which is the request Fetch sends.
        update_request_headers_for_webdriver_bidi(http_fetch_params->engine_record()->network_activity_observers(), *http_request);
        if (can_wait_at_network_phase(*http_fetch_params, Engine::NetworkPhase::BeforeRequestSent)) {
            auto returned_pending_response = PendingResponse::create(fetch_params);
            wait_at_network_phase(*http_fetch_params, Engine::NetworkPhase::BeforeRequestSent, nullptr, request, [fetch_params = NonnullRefPtr { fetch_params }, http_fetch_params, stored_response, http_cache, is_authentication_fetch, is_new_connection_fetch, include_credentials, returned_pending_response](Engine::NetworkDecision const& decision, RefPtr<Infrastructure::Response> continued_response) {
                // NB: Step 8 aborts once fetchParams is canceled, as it can be while the request is blocked.
                if (fetch_params->is_canceled()) {
                    returned_pending_response->resolve(Infrastructure::Response::appropriate_network_error(*fetch_params));
                    return;
                }
                if (decision.has<Engine::ModifyRequest>()) {
                    if (auto blocked_response = content_blocker_response(*fetch_params)) {
                        returned_pending_response->resolve(blocked_response.release_nonnull());
                        return;
                    }
                }
                auto pending_response = continue_http_network_or_cache_fetch(*fetch_params, *http_fetch_params, continued_response, stored_response, http_cache, is_authentication_fetch, is_new_connection_fetch, include_credentials);
                pending_response->when_loaded([returned_pending_response](NonnullRefPtr<Infrastructure::Response> response) { returned_pending_response->resolve(response); });
            });
            return returned_pending_response;
        }
        report_network_phase(*http_fetch_params, Engine::NetworkPhase::BeforeRequestSent, nullptr);
    }

    return continue_http_network_or_cache_fetch(fetch_params, *http_fetch_params, response, stored_response, http_cache, is_authentication_fetch, is_new_connection_fetch, include_credentials);
}

// https://fetch.spec.whatwg.org/#concept-http-network-or-cache-fetch
// An intercepted request resumes at step 8.24.
static NonnullRefPtr<PendingResponse> continue_http_network_or_cache_fetch(Infrastructure::FetchParams const& fetch_params, NonnullRefPtr<Infrastructure::FetchParams const> http_fetch_params, RefPtr<Infrastructure::Response> response, RefPtr<Infrastructure::Response> stored_response, Optional<Utf16String> http_cache, IsAuthenticationFetch is_authentication_fetch, IsNewConnectionFetch is_new_connection_fetch, HTTP::Cookie::IncludeCredentials include_credentials)
{
    auto request = fetch_params.request();
    auto http_request = http_fetch_params->request();

    // AD-HOC: A response the WebDriver BiDi before request sent steps give the fetch is its response, so no stored
    //         response replaces it.
    if (!response) {
        // 24. Set httpCache to the result of determining the HTTP cache partition, given httpRequest.
        http_cache = determine_the_http_cache_partition(*http_request);

        // 25. If httpCache is null, then set httpRequest’s cache mode to "no-store".
        if (!http_cache.has_value())
            http_request->set_cache_mode(HTTP::CacheMode::NoStore);

        // 26. If httpRequest’s cache mode is neither "no-store" nor "reload", then:
        if (http_request->cache_mode() != HTTP::CacheMode::NoStore
            && http_request->cache_mode() != HTTP::CacheMode::Reload) {
            // 1. Set storedResponse to the result of selecting a response from the httpCache, possibly needing
            //    validation, as per the "Constructing Responses from Caches" chapter of HTTP Caching [HTTP-CACHING],
            //    if any.
            // NOTE: As mandated by HTTP, this still takes the `Vary` header into account.
            stored_response = select_response_from_cache(*http_cache, *http_request);

            // 2. If storedResponse is non-null, then:
            if (stored_response) {
                // 1. If cache mode is "default", storedResponse is a stale-while-revalidate response, and httpRequest’s
                //    client is non-null, then:
                // 2. Otherwise:
                //     1. If storedResponse is a stale response, then set the revalidatingFlag.
                //     2. If the revalidatingFlag is set and httpRequest’s cache mode is neither "force-cache" nor
                //        "only-if-cached", then:
                //         1. If storedResponse’s header list contains `ETag`, then append (`If-None-Match`, `ETag`'s value)
                //            to httpRequest’s header list.
                //         2. If storedResponse’s header list contains `Last-Modified`, then append (`If-Modified-Since`,
                //            `Last-Modified`'s value) to httpRequest’s header list.
                //     3. Otherwise, set response to storedResponse and set response’s cache state to "local".

                // NB: We only cache fresh responses in WebContent. Revalidation is handled by RequestServer.
                response = stored_response;
                response->set_cache_state(Infrastructure::Response::CacheState::Local);
            }
        }
    }

    // 9. If aborted, then return the appropriate network error for fetchParams.
    if (fetch_params.is_canceled())
        return PendingResponse::create(fetch_params, Infrastructure::Response::appropriate_network_error(fetch_params));

    // 10. If response is not null, then run the WebDriver BiDi response started steps with request and response.
    // NB: They run once response's URL list is set, for a stored response as for one from HTTP-network fetch.

    RefPtr<PendingResponse> pending_forward_response;

    // 11. If response is null, then:
    if (!response) {
        // 1. If httpRequest’s cache mode is "only-if-cached", then return a network error.
        // NB: We skip this step in order to allow the disk cache in RequestServer to handle this request. If a disk
        //     cache entry does not exist, it will return a network error itself.

        // 2. Let forwardResponse be the result of running HTTP-network fetch given httpFetchParams, includeCredentials,
        //    and isNewConnectionFetch.
        pending_forward_response = nonstandard_resource_loader_file_or_http_network_fetch(*http_fetch_params, include_credentials, is_new_connection_fetch, http_cache);
    } else {
        pending_forward_response = PendingResponse::create(fetch_params, Infrastructure::Response::create());
    }

    // AD-HOC: If the controller is already in the non-spec Stopped state, we should report the stop for this request and
    //         cancel the network request immediately.
    if (http_fetch_params->control_block().is_stopped()) {
        report_fetch_error(fetch_params, "Fetch was stopped"_string);
        http_fetch_params->stop_body_transport();
    }

    auto returned_pending_response = PendingResponse::create(fetch_params);

    pending_forward_response->when_loaded([fetch_params = NonnullRefPtr { fetch_params }, response, stored_response, http_request, http_fetch_params, returned_pending_response, is_authentication_fetch, is_new_connection_fetch, include_credentials, response_was_null = !response, http_cache](NonnullRefPtr<Infrastructure::Response> resolved_forward_response) mutable {
        dbgln_if(WEB_FETCH_DEBUG, "Fetch: Running 'HTTP-network-or-cache fetch' pending_forward_response load callback");
        if (response_was_null) {
            auto forward_response = resolved_forward_response;

            // NOTE: TRACE is omitted as it is a forbidden method in Fetch.
            auto method_is_unsafe = !http_request->method().is_one_of("GET"sv, "HEAD"sv, "OPTIONS"sv);

            // 3. If httpRequest’s method is unsafe and forwardResponse’s status is in the range 200 to 399, inclusive,
            //    invalidate appropriate stored responses in httpCache, as per the "Invalidation" chapter of HTTP
            //    Caching, and set storedResponse to null.
            if (method_is_unsafe && forward_response->status() >= 200 && forward_response->status() <= 399) {
                if (http_cache.has_value())
                    invalidate_stored_responses(*http_cache, http_request->current_url());
                stored_response = nullptr;
            }

            // 4. If the revalidatingFlag is set and forwardResponse’s status is 304, then:
            //     1. Update storedResponse’s header list using forwardResponse’s header list, as per the "Freshening
            //        Stored Responses upon Validation" chapter of HTTP Caching.
            //     2. Set response to storedResponse.
            //     3. Set response’s cache state to "validated".
            // NB: We only cache fresh responses in WebContent. Revalidation is handled by RequestServer.

            // 5. If response is null, then:
            if (!response) {
                // 1. Set response to forwardResponse.
                response = forward_response;

                // 2. Store httpRequest and forwardResponse in httpCache, as per the "Storing Responses in Caches" chapter of HTTP Caching.
                // NOTE: If forwardResponse is a network error, this effectively caches the network error, which is
                //       sometimes known as "negative caching".
                // NOTE: The associated body info is stored in the cache alongside the response.
                // NB: The network fetch stores forwardResponse as its headers arrive, before the end of its body can
                //     finalize the entry.
            }
        }

        // 12. Set response’s URL list to a clone of httpRequest’s URL list.
        response->set_url_list(http_request->url_list());

        // AD-HOC: The WebDriver BiDi response started steps run here, for a stored response and for a response from
        //         HTTP-network fetch alike.
        if (!response->is_network_error()) {
            if (can_wait_at_network_phase(*http_fetch_params, Engine::NetworkPhase::ResponseStarted)) {
                wait_at_network_phase(*http_fetch_params, Engine::NetworkPhase::ResponseStarted, response, nullptr, [fetch_params, http_request, returned_pending_response, is_authentication_fetch, is_new_connection_fetch, include_credentials](Engine::NetworkDecision const&, RefPtr<Infrastructure::Response> continued_response) {
                    process_http_network_or_cache_response(*fetch_params, *http_request, *continued_response, returned_pending_response, is_authentication_fetch, is_new_connection_fetch, include_credentials);
                });
                return;
            }
            report_network_phase(*http_fetch_params, Engine::NetworkPhase::ResponseStarted, response.ptr());
        }
        process_http_network_or_cache_response(*fetch_params, *http_request, *response, returned_pending_response, is_authentication_fetch, is_new_connection_fetch, include_credentials);
    });

    // 19. Return response.
    // NOTE: Typically response’s body’s stream is still being enqueued to after returning.
    return returned_pending_response;
}

#if defined(WEB_FETCH_DEBUG)
static void log_load_request(auto const& load_request)
{
    dbgln("Fetch: Invoking ResourceLoader");
    dbgln("> {} {} HTTP/1.1", load_request.method(), load_request.url());
    for (auto const& [name, value] : load_request.headers())
        dbgln("> {}: {}", name, value);
    dbgln(">");
    for (auto line : StringView { load_request.body() }.split_view('\n', SplitBehavior::KeepEmpty))
        dbgln("> {}", line);
}

static void log_response(auto const& status_code, auto const& headers, auto const& data)
{
    dbgln("< HTTP/1.1 {}", status_code.value_or(0));
    for (auto const& [name, value] : headers.headers())
        dbgln("< {}: {}", name, value);
    dbgln("<");
    for (auto line : StringView { data }.split_view('\n', SplitBehavior::KeepEmpty))
        dbgln("< {}", line);
}
#endif

NonnullRefPtr<Engine::WholeBodyTransport> create_whole_body_transport(Engine::FetchBodyDeliveryGate& delivery_gate, Engine::FetchByteChannel& channel, NonnullRefPtr<Engine::FetchLoad> load)
{
    auto transport = Engine::WholeBodyTransport::create();
    transport->set_on_stop([delivery_gate = NonnullRefPtr { delivery_gate }, channel = NonnullRefPtr { channel }, load = move(load)] {
        // The gate detaches before the channel's ending reaches it.
        delivery_gate->detach_transport();
        (void)channel->cancel();
        load->end();
    });
    return transport;
}

Utf16String network_request_failed_error_message(Optional<StringView> error_message)
{
    return Utf16String::formatted("Load failed: {}", error_message.value_or("Unknown error"sv));
}

// https://fetch.spec.whatwg.org/#concept-http-network-fetch
// Drop-in replacement for 'HTTP-network fetch', but obviously non-standard :^)
// It also handles file:// URLs since those can also go through ResourceLoader.
NonnullRefPtr<PendingResponse> nonstandard_resource_loader_file_or_http_network_fetch(Infrastructure::FetchParams const& fetch_params, HTTP::Cookie::IncludeCredentials include_credentials, IsNewConnectionFetch is_new_connection_fetch, Optional<Utf16String> http_cache)
{
    dbgln_if(WEB_FETCH_DEBUG, "Fetch: Running 'non-standard HTTP-network fetch' with: fetch_params @ {}", &fetch_params);

    auto fetch_timing_info = fetch_params.timing_info();
    auto cross_origin_isolated_capability = fetch_params.cross_origin_isolated_capability();

    (void)include_credentials;
    (void)is_new_connection_fetch;

    auto request = fetch_params.request();
    auto* engine_record = fetch_params.engine_record();
    VERIFY(engine_record);

    auto load_request_headers = request->header_list();
    if (g_disk_cache_enabled_for_navigations_for_testing && request->mode() == Infrastructure::Request::Mode::Navigate) {
        load_request_headers = HTTP::HeaderList::create(request->header_list()->headers());
        load_request_headers->set({ HTTP::TEST_CACHE_ENABLED_HEADER, "1"sv });
    }

    Engine::NetworkLoadRequest load_request { move(load_request_headers) };
    load_request.set_url(request->current_url());
    // When an extension redirects a page's request to its own file, only the page asked for the file. A server
    // redirect requires access for the redirecting origin too.
    bool extension_redirect = request->redirected_by_extension() && URL::is_extension_scheme(request->current_url().scheme())
        && !request->is_navigation_request() && request->client_snapshot()
        && Infrastructure::is_http_or_https_scheme(request->client_snapshot()->content_blocker_source_url.scheme());
    if (auto const& url_list = request->url_list(); !extension_redirect && request->redirect_count() > 0 && url_list.size() >= 2)
        load_request.set_url_that_redirected(url_list[url_list.size() - 2]);
    load_request.set_originating_page_id(fetch_params.originating_page_id());
    load_request.set_method(request->method());
    load_request.set_cache_mode(request->cache_mode());
    load_request.set_include_credentials(include_credentials);
    // https://fetch.spec.whatwg.org/#http-network-or-cache-fetch
    // 15. If response’s status is 401, httpRequest’s response tainting is not "cors", includeCredentials is true,
    //     and request’s traversable for user prompts is a traversable navigable:
    // AD-HOC: An extension may answer the challenge to a request that the end user could be asked to sign in for, also
    //         one whose response tainting is "cors", unless the body of the request has no source to send again.
    // NB: The value only narrows what RequestServer does, so it is fine that it comes from this process.
    auto body_can_be_sent_again = request->body().has<Empty>() || request->body().get<Infrastructure::FetchBody>().source().has_value();
    load_request.set_allows_http_authentication(include_credentials == HTTP::Cookie::IncludeCredentials::Yes && may_ask_for_credentials(*request) && body_can_be_sent_again);
    load_request.set_same_site_context(request->same_site_context());
    load_request.set_initiator_type(request->initiator_type());
    load_request.set_destination(request->destination());
    load_request.set_request_mode(request->mode());
    load_request.set_referrer_policy(request->referrer_policy());
    load_request.set_is_navigation_request(request->is_navigation_request());
    load_request.set_priority(request->priority());
    load_request.set_source_url(content_blocker_source_url_for_request(*request));
    // INTEROP: Extensions do not see CORS preflights, as other browsers show them none by default. Their listeners
    //          decide on the request that the preflight is for.
    // NB: No page may set the Access-Control-Request-Method header, so only a preflight has it.
    bool is_cors_preflight = request->method() == "OPTIONS"sv && request->header_list()->contains("Access-Control-Request-Method"sv);
    if (!is_cors_preflight) {
        load_request.set_web_request_type(ContentBlocker::web_request_type_from_fetch_metadata(request->destination(), request->initiator_type(), request->mode()));
        load_request.set_redirect_chain_id(request->redirect_chain_id());
    }
    // NB: The document of a navigation is the one that started it, not the one that it navigates to.
    if (auto const& client = request->client_snapshot())
        load_request.set_web_request_document_url(client->web_request_document_url);
    auto network_isolation_key = Infrastructure::determine_the_network_partition_key(*request);
    // AD-HOC: A request of script (no destination) to a URL that the embedder treats as same-origin for request's
    //         origin is same-site, unless its client is in a frame of another site. main_fetch() keeps its response
    //         tainting "basic" only while every URL of its redirect chain is such a URL. The embedder checks this again.
    load_request.set_uses_host_permission(include_credentials == HTTP::Cookie::IncludeCredentials::Yes
        && !request->destination().has_value() && request->origin().has<URL::Origin>()
        && request_reads_url_as_of_origin(*request, request->origin().get<URL::Origin>(), request->current_url())
        && network_isolation_key.has_value() && !network_isolation_key->has_cross_site_ancestor
        && network_isolation_key->frame_site == network_isolation_key->top_level_site);
    load_request.set_network_isolation_key(move(network_isolation_key));
    if (auto const* entry = request->authentication().get_pointer<Infrastructure::Request::AuthenticationEntry>())
        load_request.set_authentication_entry_id(entry->id);

    load_request.set_top_level_creation_url(top_level_creation_url_for_request(*request));
    if (auto const& client = request->client_snapshot()) {
        load_request.set_client_document_id(client->document_id);
        auto const* origin = request->origin().get_pointer<URL::Origin>();
        load_request.set_has_origin_of_url_unlike_client(origin && !origin->is_same_origin(client->origin) && request->current_url().origin().is_same_origin(*origin));
    }

    if (auto const* body = request->body().get_pointer<Infrastructure::FetchBody>()) {
        if (auto const& source = body->source(); source.has_value())
            load_request.set_body(MUST(source->copy_to_byte_buffer()));
    }

    auto pending_response = PendingResponse::create(fetch_params);

    if constexpr (WEB_FETCH_DEBUG) {
        dbgln("Fetch: Invoking ResourceLoader");
        log_load_request(load_request);
    }

    auto& network_loader = engine_record->network_loader();
    if (!network_loader.can_load()) {
        pending_response->resolve(Infrastructure::Response::network_error("ResourceLoader is not initialized"_string));
        return pending_response;
    }

    // AD-HOC: Fetch has no content-blocking step. Rules can change during a preflight, a retry or a WebDriver pause.
    if (check_content_blocker(fetch_params).blocked) {
        network_loader.did_block_resource(request->current_url(), request->destination());
        auto blocked_response = Infrastructure::Response::blocked_network_error(Requests::NetworkError::BlockedByContentBlocker);
        report_if_blocked(fetch_params, blocked_response);
        pending_response->resolve(move(blocked_response));
        return pending_response;
    }

    // NB: Step 9 runs in NetworkBodyPump::create().
    auto navigation_hold = fetch_params.has_response_body_transfer_lease()
        ? Engine::FetchBodyDeliveryGate::NavigationHold::Held
        : Engine::FetchBodyDeliveryGate::NavigationHold::None;
    auto body_pump = NetworkBodyPump::create(&fetch_params, navigation_hold);
    auto load = engine_record->start_load();

    // A load without a RequestServer request, such as one for a file: URL, hands over its whole body at once.
    auto whole_body_transport = create_whole_body_transport(*body_pump->delivery_gate(), *body_pump->channel(), load);

    auto on_headers_received = [fetch_params = NonnullRefPtr { fetch_params }, engine_record = NonnullRefPtr { *engine_record }, pending_response, request, body_pump, whole_body_transport, http_cache, load](Engine::NetworkTransportHandle* network_transport, HTTP::HeaderList const& response_headers, Optional<u32> status_code, Optional<String> const& reason_phrase, Requests::CacheState cache_state) {
        // A leased RequestServer request can run a callback after it has finished, once its load has ended.
        if (network_transport && load->has_ended())
            return;

        // 8. Run these steps, but abort when fetchParams is canceled:
        // AD-HOC: A stopped fetch is not canceled, but takes no more headers either. A load without a RequestServer
        //         request takes its headers regardless.
        if (network_transport && !fetch_params->control_block().is_ongoing())
            return;

        if (network_transport) {
            Engine::Event::TransportActivity::ResponseHeaders headers {
                .status_code = status_code.value_or(0),
                .reason_phrase = reason_phrase,
                .headers = response_headers.headers(),
                .cache_state = cache_state,
            };
            engine_record->report_network_activity(network_transport->request_id(), network_transport->id(), move(headers));
        }

        if (pending_response->is_resolved()) {
            // RequestServer will send us the response headers twice, the second time being for HTTP trailers. This
            // fetch algorithm is not interested in trailers, so just drop them here.
            return;
        }

        // AD-HOC: Record that the response has arrived, which consume_a_preloaded_resource() checks before
        //         re-targeting this fetch.
        fetch_params->control_block().set_response_arrived();

        auto response = Infrastructure::Response::create();
        response->set_status(status_code.value_or(200));

        if (reason_phrase.has_value())
            response->set_status_message(reason_phrase->to_byte_string());

        // AD-HOC: RequestServer selects responses from the HTTP cache on WebContent's behalf, so it reports whether
        //         this response was served from a stored response ("local") or from a stored response that the
        //         server has confirmed is still fresh ("validated"). This stands in for steps 8.26.2 and 11.4 of
        //         HTTP-network-or-cache fetch, which set the cache state on the stored response.
        switch (cache_state) {
        case Requests::CacheState::NotCached:
            break;
        case Requests::CacheState::Local:
            response->set_cache_state(Infrastructure::Response::CacheState::Local);
            break;
        case Requests::CacheState::Validated:
            response->set_cache_state(Infrastructure::Response::CacheState::Validated);
            break;
        }

        if (network_transport) {
            response->set_network_transport({
                .handle = *network_transport,
                .body_delivery_gate = body_pump->delivery_gate(),
                .body_channel = body_pump->channel(),
            });
        } else {
            // A body without a RequestServer request is never held for its navigation.
            body_pump->delivery_gate()->release_hold();
            whole_body_transport->attach_to(*body_pump->delivery_gate());
        }

        (void)request;
        if constexpr (WEB_FETCH_DEBUG) {
            dbgln("Fetch: ResourceLoader load for '{}' {}: (status {})",
                request->url(),
                Infrastructure::is_ok_status(response->status()) ? "complete"sv : "failed"sv,
                response->status());
            log_response(status_code, response_headers, ReadonlyBytes {});
        }

        for (auto const& [name, value] : response_headers.headers())
            response->header_list()->append({ name, value });

        // NB: HTTP-network-or-cache fetch's "Store httpRequest and forwardResponse in httpCache" runs here, as the
        //     headers arrive, so that the entry exists before the end of the body finalizes it.
        RustFFI::HttpCachePartition* memory_cache = nullptr;
        if (http_cache.has_value())
            memory_cache = store_response_in_cache(*http_cache, *request, *response);

        body_pump->set_response(response, memory_cache);

        // 14. Set response’s body to a new body whose stream is stream.
        // NB: The stream is made from the channel when the body's view is made.
        response->set_body(Infrastructure::ResponseBody { body_pump->channel(), {} });

        // 17. Return response.
        // NOTE: Typically response’s body’s stream is still being enqueued to after returning.
        pending_response->resolve(response);
        load->did_give_response();
    };

    // 16. Run these steps in parallel:
    auto on_data_received = [control_block = NonnullRefPtr { fetch_params.control_block() }, engine_record = NonnullRefPtr { *engine_record }, body_pump, whole_body_transport, load](Engine::NetworkTransportHandle* network_transport, Requests::ResponseData data) {
        if (network_transport && load->has_ended())
            return;

        if (network_transport && control_block->is_ongoing() && engine_record->network_activity_observers().has_devtools_client()) {
            auto const* file_backed_slice = data.file_backed_slice();
            auto bytes = file_backed_slice ? file_backed_slice->slice : MUST(Core::ImmutableBytes::copy(data.bytes()));
            Engine::Event::TransportActivity::ResponseBodyBytes body_bytes { move(bytes) };
            engine_record->report_network_activity(network_transport->request_id(), network_transport->id(), move(body_bytes));
        }

        if (!whole_body_transport->is_attached()) {
            body_pump->handle_network_data(move(data));
            return;
        }
        auto body = MUST(Core::ImmutableBytes::copy(data.bytes()));
        auto on_body_data = [body_pump](Requests::ResponseData data) {
            body_pump->handle_network_data(move(data));
        };
        whole_body_transport->set_body(move(body), move(on_body_data));
    };

    auto on_cached_body_available = [body_pump](Core::ImmutableBytes data) {
        body_pump->set_cached_response_body(move(data));
    };

    // A CORS preflight's network phases are those of its own timing info, not the fetch's.
    auto reports_network_phases = !fetch_params.is_cors_preflight();
    auto complete_load = [fetch_params = NonnullRefPtr { fetch_params }, pending_response, body_pump, request, fetch_timing_info, cross_origin_isolated_capability, engine_record = NonnullRefPtr { *engine_record }, reports_network_phases, load](bool success, Requests::RequestTimingInfo const& timing_info, Optional<StringView> error_message) {
        if (success) {
            auto network_phases = fetch_timing_info->final_network_phases(timing_info, cross_origin_isolated_capability);
            fetch_timing_info->set_network_phases(network_phases);
            if (reports_network_phases)
                engine_record->event_sink().handle_event(Engine::Event::RequestTransmissionEnded { move(network_phases) });
            body_pump->handle_network_complete(Infrastructure::is_http_or_https_scheme(request->current_url().scheme()) ? Optional<i64>(timing_info.encoded_body_size) : Optional<i64> {});
        } else {
            auto error = network_request_failed_error_message(error_message);
            body_pump->handle_network_error(error.to_utf8_but_should_be_ported_to_utf16());

            if (!pending_response->is_resolved()) {
                pending_response->resolve(Infrastructure::Response::network_error(error.to_utf8_but_should_be_ported_to_utf16()));
                load->did_give_response();
            }
        }
    };

    auto on_complete = [control_block = NonnullRefPtr { fetch_params.control_block() }, engine_record = NonnullRefPtr { *engine_record }, body_pump, complete_load, whole_body_transport, load](bool success, Requests::RequestTimingInfo const& timing_info, Optional<StringView> error_message, Optional<Engine::NetworkLoader::NetworkRequestEnd> const& network_request_end) {
        if (network_request_end.has_value()) {
            if (load->has_ended())
                return;

            // 1. Run these steps, but abort when fetchParams is canceled:
            // AD-HOC: A stopped fetch is not canceled, but takes no more of its body either.
            if (!control_block->is_ongoing()) {
                body_pump->handle_network_teardown(Requests::Request::TeardownReason::Stopped);
                load->end_at_its_last_callback();
                return;
            }

            Engine::Event::TransportActivity::RequestFinished finished {
                .total_size = network_request_end->total_size,
                .timing_info = timing_info,
                .network_error = network_request_end->network_error,
            };
            engine_record->report_network_activity(network_request_end->request_id, network_request_end->transport_id, move(finished));
        }

        if (!success || !whole_body_transport->is_attached()) {
            complete_load(success, timing_info, error_message);
            load->end_at_its_last_callback();
            return;
        }
        whole_body_transport->when_delivered([control_block, body_pump, complete_load, timing_info, load] {
            // 1. Run these steps, but abort when fetchParams is canceled:
            // AD-HOC: A stopped fetch is not canceled, but takes no more of its body either.
            if (!control_block->is_ongoing()) {
                body_pump->handle_network_teardown(Requests::Request::TeardownReason::Stopped);
                load->end();
                return;
            }
            complete_load(true, timing_info, {});
            load->end();
        });
    };

    auto transfer_lease = fetch_params.has_response_body_transfer_lease()
        ? Requests::RequestClient::TransferLease::Yes
        : Requests::RequestClient::TransferLease::No;
    auto network_transport = network_loader.load(load_request, move(on_headers_received), move(on_data_received), move(on_cached_body_available), move(on_complete), transfer_lease);
    if (network_transport) {
        engine_record->report_network_activity(network_transport->request_id(), network_transport->id(), network_request_started(load_request, *request));
        body_pump->delivery_gate()->attach_transport(*network_transport);
        engine_record->add_network_transport(*network_transport, *body_pump->delivery_gate());
        network_transport->set_on_teardown([body_pump, load](Requests::Request::TeardownReason reason) {
            if (load->has_ended())
                return;
            body_pump->handle_network_teardown(reason);
            load->end_at_its_last_callback();
        });
        if (request->destination() == Infrastructure::Request::Destination::Font) {
            network_transport->set_on_requires_network([control_block = NonnullRefPtr { fetch_params.control_block() }] {
                control_block->set_requires_network();
            });
        }
        fetch_params.set_body_transport(*network_transport);
        fetch_params.control_block().set_has_started_request();
    } else {
        fetch_params.set_body_transport(whole_body_transport);
    }

    // To transmit request’s body body, run these steps:
    // NB: A CORS preflight's fetch params have no request body algorithms.
    if (!fetch_params.is_cors_preflight()) {
        auto& event_sink = engine_record->event_sink();

        // 1. If body is null and fetchParams’s process request end-of-body is non-null, then queue a fetch task given
        //    fetchParams’s process request end-of-body and fetchParams’s task destination.
        // NB: The fetch's event sink checks for process request end-of-body and queues the task, on the fetch's agent.
        if (request->body().has<Empty>()) {
            event_sink.handle_event(Engine::Event::RequestBodyEndOfBody { .body_is_null = true });
        }
        // 2. Otherwise, if body is non-null:
        // NB: The fetch's event sink defines processBodyChunk, processEndOfBody and processBodyError (steps 1 to 3),
        //     and runs them on the fetch's agent.
        else if (auto const* body = request->body().get_pointer<Infrastructure::FetchBody>()) {
            // 4. Incrementally read request’s body given processBodyChunk, processEndOfBody, processBodyError, and
            //    fetchParams’s task destination.
            // AD-HOC: A request holds its body's source and length but not its stream. A body with a source is read in
            //         the chunks RequestServer reports sending it in, when it goes over the network, and otherwise as
            //         one chunk of the whole source. A body without a source is read through the reader fetch()
            //         acquired for its stream. If fetch() also acquired a reader for the stream of a body with a
            //         source, the stream is read to its end through it, and what is read is ignored.
            auto const& source = body->source();
            if (source.has_value() && source->size() > 0 && network_transport) {
                network_transport->set_on_upload_progress([engine_record = NonnullRefPtr { *engine_record }, length = source->size(), bytes_read = u64 { 0 }, load](u64 bytes_sent) mutable {
                    if (load->has_ended())
                        return;
                    bytes_sent = min(bytes_sent, length);
                    if (bytes_sent <= bytes_read)
                        return;
                    auto chunk_length = bytes_sent - bytes_read;
                    bytes_read = bytes_sent;

                    engine_record->event_sink().handle_event(Engine::Event::RequestBodyProgress { chunk_length });
                    if (bytes_read == length)
                        engine_record->event_sink().handle_event(Engine::Event::RequestBodyEndOfBody {});
                });
            } else if (source.has_value()) {
                if (auto length = source->size(); length > 0)
                    event_sink.handle_event(Engine::Event::RequestBodyProgress { length });
                event_sink.handle_event(Engine::Event::RequestBodyEndOfBody {});
            } else {
                event_sink.handle_event(Engine::Event::ReadRequestBodyStream {});
            }

            if (source.has_value())
                event_sink.handle_event(Engine::Event::RequestBodySentFromSource {});
        }
    }

    return pending_response;
}

// https://fetch.spec.whatwg.org/#cors-preflight-fetch-0
// NB: request is given as its fetch params.
NonnullRefPtr<PendingResponse> cors_preflight_fetch(Infrastructure::FetchParams const& fetch_params)
{
    auto& request = *fetch_params.request();
    dbgln_if(WEB_FETCH_DEBUG, "Fetch: Running 'CORS-preflight fetch' with request @ {}", &request);

    // 1. Let preflight be a new request whose method is `OPTIONS`, URL list is a clone of request’s URL list, initiator is
    //    request’s initiator, destination is request’s destination, origin is request’s origin, referrer is request’s referrer,
    //    referrer policy is request’s referrer policy, mode is "cors", response tainting is "cors", and WebDriver id is
    //    request’s WebDriver id.
    // NB: WebDriver BiDi keeps a request's WebDriver id, and gives the preflight's network events that of request.
    auto preflight = Fetch::Infrastructure::Request::create();
    preflight->set_method("OPTIONS"sv);
    preflight->set_url_list(request.url_list());
    preflight->set_client(request.client());
    preflight->set_client_snapshot(request.client_snapshot());
    preflight->set_initiator(request.initiator());
    preflight->set_initiator_type(request.initiator_type());
    preflight->set_destination(request.destination());
    preflight->set_origin(request.origin());
    preflight->set_referrer(request.referrer());
    preflight->set_referrer_policy(request.referrer_policy());
    preflight->set_mode(Infrastructure::Request::Mode::CORS);
    preflight->set_response_tainting(Infrastructure::Request::ResponseTainting::CORS);

    // 2. Append (`Accept`, `*/*`) to preflight’s header list.
    preflight->header_list()->append({ "Accept"sv, "*/*"sv });

    // 3. Append (`Access-Control-Request-Method`, request’s method) to preflight’s header list.
    auto temp_header = HTTP::Header::isomorphic_encode("Access-Control-Request-Method"sv, request.method());
    preflight->header_list()->append(move(temp_header));

    // 4. Let headers be the CORS-unsafe request-header names with request’s header list.
    auto headers = Infrastructure::get_cors_unsafe_header_names(request.header_list());

    // 5. If headers is not empty, then:
    if (!headers.is_empty()) {
        // 1. Let value be the items in headers separated from each other by `,`.
        // NOTE: This intentionally does not use combine, as 0x20 following 0x2C is not the way this was implemented,
        //       for better or worse.
        auto value = ByteString::join(',', headers);

        // 2. Append (`Access-Control-Request-Headers`, value) to preflight’s header list.
        preflight->header_list()->append({ "Access-Control-Request-Headers"sv, move(value) });
    }

    // 6. Let response be the result of running HTTP-network-or-cache fetch given a new fetch params whose request is preflight.
    // FIXME: The spec doesn't say anything about timing_info here, but FetchParams requires a non-null FetchTimingInfo object.
    auto timing_info = Infrastructure::FetchTimingInfo::create();
    // AD-HOC: The preflight's network request is loaded for the page of the fetch it is for, and reported as one of
    //         that fetch's network requests. Its fetch params name that fetch's controller, with a control block of
    //         their own.
    auto preflight_fetch_params = Infrastructure::FetchParams::create(fetch_params.controller_token(), Infrastructure::FetchControlBlock::create(), preflight, timing_info, fetch_params.loader_config_snapshot());
    auto* engine_record = fetch_params.engine_record();
    VERIFY(engine_record);
    preflight_fetch_params->set_engine_record(*engine_record);
    preflight_fetch_params->set_cors_preflight_id(engine_record->start_cors_preflight());
    preflight_fetch_params->set_originating_page_id(fetch_params.originating_page_id());

    auto returned_pending_response = PendingResponse::create(fetch_params);

    auto blocked_response = content_blocker_response(preflight_fetch_params);
    auto preflight_response = blocked_response ? PendingResponse::create(preflight_fetch_params, blocked_response.release_nonnull()) : http_network_or_cache_fetch(preflight_fetch_params);

    preflight_response->when_loaded([request = fetch_params.request(), returned_pending_response, preflight_fetch_params](NonnullRefPtr<Infrastructure::Response> response) {
        dbgln_if(WEB_FETCH_DEBUG, "Fetch: Running 'CORS-preflight fetch' preflight_response load callback");

        // AD-HOC: A preflight's response, which no fetch response handover takes, runs the WebDriver BiDi fetch error
        //         or response completed steps here.
        if (response->is_network_error())
            report_fetch_error(*preflight_fetch_params, response->network_error_message().value_or("Preflight failed"_string));
        else
            report_response_completed(*preflight_fetch_params, response);

        // NB: Only the preflight response's headers are read.
        preflight_fetch_params->stop_body_transport();

        // 7. If a CORS check for request and response returns success and response’s status is an ok status, then:
        // NOTE: The CORS check is done on request rather than preflight to ensure the correct credentials mode is used.
        if (cors_check(*request, response) && Infrastructure::is_ok_status(response->status())) {
            // 1. Let methods be the result of extracting header list values given `Access-Control-Allow-Methods` and response’s header list.
            auto methods_or_failure = response->header_list()->extract_header_list_values("Access-Control-Allow-Methods"sv);

            // 2. Let headerNames be the result of extracting header list values given `Access-Control-Allow-Headers` and
            //    response’s header list.
            auto header_names_or_failure = response->header_list()->extract_header_list_values("Access-Control-Allow-Headers"sv);

            // 3. If either methods or headerNames is failure, return a network error.
            if (methods_or_failure.has<HTTP::HeaderList::ExtractHeaderParseFailure>()) {
                returned_pending_response->resolve(Infrastructure::Response::network_error("The Access-Control-Allow-Methods in the CORS-preflight response is syntactically invalid"_string));
                return;
            }
            if (header_names_or_failure.has<HTTP::HeaderList::ExtractHeaderParseFailure>()) {
                returned_pending_response->resolve(Infrastructure::Response::network_error("The Access-Control-Allow-Headers in the CORS-preflight response is syntactically invalid"_string));
                return;
            }

            // NOTE: We treat "methods_or_failure" being `Empty` as empty Vector here.
            auto methods = methods_or_failure.visit(
                [](Vector<ByteString>& methods) { return move(methods); },
                [](auto) -> Vector<ByteString> { return {}; });

            // NOTE: We treat "header_names_or_failure" being `Empty` as empty Vector here.
            auto header_names = header_names_or_failure.visit(
                [](Vector<ByteString>& header_names) { return move(header_names); },
                [](auto) -> Vector<ByteString> { return {}; });

            // 4. If methods is null and request’s use-CORS-preflight flag is set, then set methods to a new list containing request’s method.
            // NOTE: This ensures that a CORS-preflight fetch that happened due to request’s use-CORS-preflight flag being set is cached.
            if (methods.is_empty() && request->use_cors_preflight())
                methods = { request->method() };

            // 5. If request’s method is not in methods, request’s method is not a CORS-safelisted method, and request’s credentials mode
            //    is "include" or methods does not contain `*`, then return a network error.
            if (!methods.contains_slow(request->method()) && !HTTP::is_cors_safelisted_method(request->method())) {
                if (request->credentials_mode() == Infrastructure::Request::CredentialsMode::Include) {
                    returned_pending_response->resolve(Infrastructure::Response::network_error(TRY_OR_IGNORE(String::formatted("Non-CORS-safelisted method '{}' not found in the CORS-preflight response's Access-Control-Allow-Methods header (the header may be missing). '*' is not allowed as the main request includes credentials.", request->method()))));
                    return;
                }

                if (!methods.contains_slow("*"sv)) {
                    returned_pending_response->resolve(Infrastructure::Response::network_error(TRY_OR_IGNORE(String::formatted("Non-CORS-safelisted method '{}' not found in the CORS-preflight response's Access-Control-Allow-Methods header and there was no '*' entry. The header may be missing.", request->method()))));
                    return;
                }
            }

            // 6. If one of request’s header list’s names is a CORS non-wildcard request-header name and is not a byte-case-insensitive match
            //    for an item in headerNames, then return a network error.
            for (auto const& header : *request->header_list()) {
                if (Infrastructure::is_cors_non_wildcard_request_header_name(header.name)) {
                    bool is_in_header_names = false;

                    for (auto const& allowed_header_name : header_names) {
                        if (allowed_header_name.equals_ignoring_ascii_case(header.name)) {
                            is_in_header_names = true;
                            break;
                        }
                    }

                    if (!is_in_header_names) {
                        returned_pending_response->resolve(Infrastructure::Response::network_error(TRY_OR_IGNORE(String::formatted("Main request contains the header '{}' that is not specified in the CORS-preflight response's Access-Control-Allow-Headers header (the header may be missing). '*' does not capture this header.", header.name))));
                        return;
                    }
                }
            }

            // 7. For each unsafeName of the CORS-unsafe request-header names with request’s header list, if unsafeName is not a
            //    byte-case-insensitive match for an item in headerNames and request’s credentials mode is "include" or headerNames
            //    does not contain `*`, return a network error.
            auto unsafe_names = Infrastructure::get_cors_unsafe_header_names(request->header_list());
            for (auto const& unsafe_name : unsafe_names) {
                bool is_in_header_names = false;

                for (auto const& header_name : header_names) {
                    if (unsafe_name.equals_ignoring_ascii_case(header_name)) {
                        is_in_header_names = true;
                        break;
                    }
                }

                if (!is_in_header_names) {
                    if (request->credentials_mode() == Infrastructure::Request::CredentialsMode::Include) {
                        returned_pending_response->resolve(Infrastructure::Response::network_error(TRY_OR_IGNORE(String::formatted("CORS-unsafe request-header '{}' not found in the CORS-preflight response's Access-Control-Allow-Headers header (the header may be missing). '*' is not allowed as the main request includes credentials.", unsafe_name))));
                        return;
                    }

                    if (!header_names.contains_slow("*"sv)) {
                        returned_pending_response->resolve(Infrastructure::Response::network_error(TRY_OR_IGNORE(String::formatted("CORS-unsafe request-header '{}' not found in the CORS-preflight response's Access-Control-Allow-Headers header and there was no '*' entry. The header may be missing.", unsafe_name))));
                        return;
                    }
                }
            }

            // 8. Let max-age be the result of extracting header list values given `Access-Control-Max-Age` and response's header list.
            auto max_age_result = response->header_list()->extract_header_list_values("Access-Control-Max-Age"sv);
            auto* maybe_max_age = max_age_result.get_pointer<Vector<ByteString>>();

            // 9. If max-age is failure or null, then set max-age to 5.
            // 10. If max-age is greater than an imposed limit on max-age, then set max-age to the imposed limit.
            auto max_age = AK::Duration::from_seconds(5);
            if (maybe_max_age && maybe_max_age->size() == 1) {
                if (auto maybe_number = maybe_max_age->first().to_number<i32>(); maybe_number.has_value())
                    max_age = min(AK::Duration::from_seconds(maybe_number.value()), Infrastructure::PreflightCache::MAX_AGE_LIMIT);
            }

            // 11. If the user agent does not provide for a cache, then return response.
            // NB: We do provide for a cache, so continue.

            // 12. For each method in methods for which there is a method cache entry match using request, set matching entry's max-age
            //     to max-age.
            // 13. For each method in methods for which there is no method cache entry match using request, create a new cache entry
            //     with request, max-age, method, and null.
            // 14. For each headerName in headerNames for which there is a header-name cache entry match using request, set matching
            //     entry's max-age to max-age.
            // 15. For each headerName in headerNames for which there is no header-name cache entry match using request, create a
            //     new cache entry with request, max-age, null, and headerName.
            auto& preflight_cache = preflight_fetch_params->engine_record()->preflight_cache();
            preflight_cache.cache_methods_and_header_names(request, methods, header_names, max_age);

            // 16. Return response.
            returned_pending_response->resolve(response);
            return;
        }

        // 8. Otherwise, return a network error.
        returned_pending_response->resolve(Infrastructure::Response::network_error("CORS-preflight check failed"_string));
    });

    return returned_pending_response;
}

// https://w3c.github.io/webappsec-fetch-metadata/#abstract-opdef-set-dest
void set_sec_fetch_dest_header(Infrastructure::Request& request)
{
    // 1. Assert: r’s current URL is a potentially trustworthy URL.
    VERIFY(SecureContexts::is_url_potentially_trustworthy(request.current_url()) == SecureContexts::Trustworthiness::PotentiallyTrustworthy);

    // 2. Let header be a Structured Header whose value is a token.
    // FIXME: This is handled below, as Serenity doesn't have APIs for RFC 8941.

    // 3. If r’s destination is the empty string, set header’s value to the string "empty". Otherwise, set header’s value to r’s destination.
    auto value = request.destination().has_value()
        ? Infrastructure::request_destination_to_string(*request.destination())
        : "empty"sv;

    // 4. Set a structured field value `Sec-Fetch-Dest`/header in r’s header list.
    request.header_list()->append({ "Sec-Fetch-Dest"sv, value });
}

// https://w3c.github.io/webappsec-fetch-metadata/#abstract-opdef-set-dest
void set_sec_fetch_mode_header(Infrastructure::Request& request)
{
    // 1. Assert: r’s current URL is a potentially trustworthy URL.
    VERIFY(SecureContexts::is_url_potentially_trustworthy(request.current_url()) == SecureContexts::Trustworthiness::PotentiallyTrustworthy);

    // 2. Let header be a Structured Header whose value is a token.
    // FIXME: This is handled below, as Serenity doesn't have APIs for RFC 8941.

    // 3. Set header’s value to r’s mode.
    // INTEROP: Chrome and Firefox send "navigate" for a hyperlink's download, and servers reject "no-cors" ones as
    //          hotlinking. See https://github.com/whatwg/html/issues/5548.
    auto value = request.initiator() == Infrastructure::Request::Initiator::Download
        ? Infrastructure::request_mode_to_string(Infrastructure::Request::Mode::Navigate)
        : Infrastructure::request_mode_to_string(request.mode());

    // 4. Set a structured field value `Sec-Fetch-Mode`/header in r’s header list.
    request.header_list()->append({ "Sec-Fetch-Mode"sv, value });
}

// https://w3c.github.io/webappsec-fetch-metadata/#abstract-opdef-set-site
void set_sec_fetch_site_header(Infrastructure::Request& request)
{
    // 1. Assert: r’s current URL is a potentially trustworthy URL.
    VERIFY(SecureContexts::is_url_potentially_trustworthy(request.current_url()) == SecureContexts::Trustworthiness::PotentiallyTrustworthy);

    // 2. Let header be a Structured Header whose value is a token.
    // FIXME: This is handled below, as Serenity doesn't have APIs for RFC 8941.

    // 3. Set header’s value to same-origin.
    auto value = "same-origin"sv;

    // 4. If r is a navigation request that was explicitly caused by a user’s interaction with the user agent (by typing an address
    //    into the user agent directly, for example, or by clicking a bookmark, etc.), then set header’s value to none.
    if (request.is_navigation_request() && request.user_agent_initiated())
        value = "none"sv;

    // 5. If header’s value is not none, then for each url in r’s url list:
    if (!value.equals_ignoring_ascii_case("none"sv)) {
        VERIFY(request.origin().has<URL::Origin>());
        auto const& request_origin = request.origin().get<URL::Origin>();

        // AD-HOC: The URLs of the request's redirect chain come before them.
        request.for_each_url_from_redirect_chain_on([&](URL::URL const& url) {
            // 1. If url is same origin with r’s origin, continue.
            // AD-HOC: A URL whose response the origin reads as its own, which main_fetch() allows while the response
            //         tainting stays "basic", counts as same-origin.
            if (url.origin().is_same_origin(request_origin) || request_reads_url_as_of_origin(request, request_origin, url))
                return IterationDecision::Continue;

            // 2. Set header’s value to cross-site.
            value = "cross-site"sv;

            // 3. If r’s origin is not same site with url’s origin, then break.
            if (!request_origin.is_same_site(url.origin()))
                return IterationDecision::Break;

            // 4. Set header’s value to same-site.
            value = "same-site"sv;
            return IterationDecision::Continue;
        });
    }

    // 6. Set a structured field value `Sec-Fetch-Site`/header in r’s header list.
    request.header_list()->append({ "Sec-Fetch-Site"sv, value });
}

// https://w3c.github.io/webappsec-fetch-metadata/#abstract-opdef-set-user
void set_sec_fetch_user_header(Infrastructure::Request& request)
{
    // 1. Assert: r’s current URL is a potentially trustworthy URL.
    VERIFY(SecureContexts::is_url_potentially_trustworthy(request.current_url()) == SecureContexts::Trustworthiness::PotentiallyTrustworthy);

    // 2. If r is not a navigation request, or if r’s user-activation is false, return.
    if (!request.is_navigation_request() || !request.user_activation())
        return;

    // 3. Let header be a Structured Header whose value is a token.
    // FIXME: This is handled below, as Serenity doesn't have APIs for RFC 8941.

    // 4. Set header’s value to true.
    // NOTE: See https://datatracker.ietf.org/doc/html/rfc8941#name-booleans for boolean format in RFC 8941.
    static ByteString const& value = *new ByteString("?1"sv);

    // 5. Set a structured field value `Sec-Fetch-User`/header in r’s header list.
    request.header_list()->append({ "Sec-Fetch-User"sv, value });
}

static Optional<StringView> product_major_version(StringView user_agent, StringView product)
{
    auto index = user_agent.find(product);
    if (!index.has_value())
        return {};

    auto version = user_agent.substring_view(*index + product.length());
    size_t length = 0;
    while (length < version.length() && is_ascii_digit(version[length]))
        ++length;
    if (length == 0)
        return {};

    return version.substring_view(0, length);
}

// The GREASE brand Chrome generates for a major version, so that nothing can hardcode the brand list. Both the
// punctuation and the version fall out of the major version alone. Blink GetGreasedUserAgentBrandVersion in
// components/embedder_support/user_agent_utils.cc.
// https://wicg.github.io/ua-client-hints/#create-arbitrary-brands-section
static ByteString greased_brand_version(u32 seed)
{
    static constexpr Array greasey_chars { " "sv, "("sv, ":"sv, "-"sv, "."sv, "/"sv, ")"sv, ";"sv, "="sv, "?"sv, "_"sv };
    static constexpr Array greased_versions { "8"sv, "99"sv, "24"sv };

    return ByteString::formatted("\"Not{}A{}Brand\";v=\"{}\"",
        greasey_chars[seed % greasey_chars.size()],
        greasey_chars[(seed + 1) % greasey_chars.size()],
        greased_versions[seed % greased_versions.size()]);
}

// Where each brand lands once the list is permuted by the major version, so the GREASE entry doesn't sit in a
// fixed slot. Blink GetRandomOrder/ShuffleBrandList in components/embedder_support/user_agent_utils.cc.
static Vector<size_t> brand_list_order(u32 seed, size_t size)
{
    VERIFY(size == 2 || size == 3);

    static constexpr Array<Array<size_t, 3>, 6> orders { { { 0, 1, 2 }, { 0, 2, 1 }, { 1, 0, 2 }, { 1, 2, 0 }, { 2, 0, 1 }, { 2, 1, 0 } } };

    Vector<size_t> order;
    if (size == 2) {
        order.append(seed % size);
        order.append((seed + 1) % size);
    } else {
        for (auto slot : orders[seed % orders.size()])
            order.append(slot);
    }

    // Blink writes list[i] into slot order[i], so invert that to read the list in output order.
    Vector<size_t> indices;
    indices.resize(size);
    for (size_t i = 0; i < size; ++i)
        indices[order[i]] = i;
    return indices;
}

// https://wicg.github.io/ua-client-hints/
void append_user_agent_client_hints_for_request(Infrastructure::Request& request)
{
    if (SecureContexts::is_url_potentially_trustworthy(request.current_url()) != SecureContexts::Trustworthiness::PotentiallyTrustworthy)
        return;

    auto user_agent = request.header_list()->get("User-Agent"sv);
    if (!user_agent.has_value())
        return;

    auto chrome_version = product_major_version(*user_agent, "Chrome/"sv);
    if (!chrome_version.has_value())
        return;

    auto seed = chrome_version->to_number<u32>();
    if (!seed.has_value())
        return;

    // A Chromium-based browser at this major version sends exactly this list, in this order, so a server that
    // checks the GREASE entry against the version it claims sees what it expects.
    Vector<ByteString> brand_list;
    brand_list.append(greased_brand_version(*seed));
    brand_list.append(ByteString::formatted("\"Chromium\";v=\"{}\"", *chrome_version));
    if (auto version = product_major_version(*user_agent, ENGINE_NAME "/"sv); version.has_value())
        brand_list.append(ByteString::formatted("\"{}\";v=\"{}\"", ENGINE_NAME, *version));

    StringBuilder brands;
    bool first = true;
    for (auto index : brand_list_order(*seed, brand_list.size())) {
        if (!first)
            brands.append(", "sv);
        brands.append(brand_list[index]);
        first = false;
    }

    auto platform = [&]() -> StringView {
        if (user_agent->contains("Android"sv))
            return "Android"sv;
        if (user_agent->contains("iPhone"sv) || user_agent->contains("iPad"sv))
            return "iOS"sv;
        if (user_agent->contains("Macintosh"sv))
            return "macOS"sv;
        if (user_agent->contains("Windows"sv))
            return "Windows"sv;
        if (user_agent->contains("X11"sv) || user_agent->contains("Linux"sv))
            return "Linux"sv;
        return "Unknown"sv;
    }();

    auto& headers = *request.header_list();
    if (!headers.contains("Sec-CH-UA"sv))
        headers.append({ "Sec-CH-UA"sv, brands.to_byte_string() });
    if (!headers.contains("Sec-CH-UA-Mobile"sv))
        headers.append({ "Sec-CH-UA-Mobile"sv, user_agent->contains("Mobile"sv) ? "?1"sv : "?0"sv });
    if (!headers.contains("Sec-CH-UA-Platform"sv))
        headers.append({ "Sec-CH-UA-Platform"sv, ByteString::formatted("\"{}\"", platform) });
}

// https://w3c.github.io/webappsec-fetch-metadata/#abstract-opdef-append-the-fetch-metadata-headers-for-a-request
void append_fetch_metadata_headers_for_request(Infrastructure::Request& request)
{
    // 1. If r’s current URL is not an potentially trustworthy URL, return.
    if (SecureContexts::is_url_potentially_trustworthy(request.current_url()) != SecureContexts::Trustworthiness::PotentiallyTrustworthy)
        return;

    // 2. Set the Sec-Fetch-Dest header for r.
    set_sec_fetch_dest_header(request);

    // 3. Set the Sec-Fetch-Mode header for r.
    set_sec_fetch_mode_header(request);

    // 4. Set the Sec-Fetch-Site header for r.
    set_sec_fetch_site_header(request);

    // 5. Set the Sec-Fetch-User header for r.
    set_sec_fetch_user_header(request);
}

void set_http_memory_cache_enabled(bool const enabled)
{
    g_http_memory_cache_enabled = enabled;
}

void set_disk_cache_enabled_for_navigations_for_testing(bool const enabled)
{
    g_disk_cache_enabled_for_navigations_for_testing = enabled;
}

bool disk_cache_enabled_for_navigations_for_testing()
{
    return g_disk_cache_enabled_for_navigations_for_testing;
}

bool http_memory_cache_enabled()
{
    return g_http_memory_cache_enabled;
}

size_t http_memory_cache_partition_count_for_testing()
{
    return RustFFI::fetch_http_cache_partition_count();
}

bool http_memory_cache_can_hold_body_in_memory(size_t size)
{
    return RustFFI::fetch_http_cache_can_hold_body_in_memory(size);
}

void evict_http_memory_cache_entries_over_limits()
{
    RustFFI::fetch_http_cache_evict_until_within_limits();
}

void clear_http_memory_cache_entries()
{
    RustFFI::fetch_http_cache_clear(false);
}

void clear_website_http_memory_cache_entries()
{
    RustFFI::fetch_http_cache_clear(true);
}

}
