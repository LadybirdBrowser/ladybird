/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/JsonValue.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <LibHTTP/Cache/CacheMode.h>
#include <LibHTTP/Header.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/Forward.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWebCommon/Bindings/PerformanceNavigationTiming.h>
#include <LibWebCommon/DOM/AncestorOrigins.h>
#include <LibWebCommon/Export.h>
#include <LibWebCommon/Fetch/Infrastructure/ConnectionTimingInfo.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/RequestReferrer.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/ResponseCacheState.h>
#include <LibWebCommon/Fetch/Infrastructure/RedirectTaint.h>
#include <LibWebCommon/HTML/CrossOrigin/OpenerPolicy.h>
#include <LibWebCommon/HTML/CrossOrigin/OpenerPolicyEnforcementResult.h>
#include <LibWebCommon/HTML/CrossOriginIsolationMode.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/SandboxingFlagSet.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebCommon/HTML/SerializedPolicyContainer.h>
#include <LibWebCommon/HTML/UserNavigationInvolvement.h>
#include <LibWebCommon/PermissionsPolicy/PermissionsPolicy.h>
#include <LibWebCommon/ReferrerPolicy/ReferrerPolicy.h>
#include <LibWebCommon/ServiceWorker/ServiceWorkerDescriptor.h>
#include <LibWebCommon/WebExtensions/ContentScripts.h>

class ServiceWorkerResponseBodySinkEndpoint;

namespace Web::HTML {

// The DevTools ids of the requests the UI process fetches start here, above those of RequestServer clients' requests.
constexpr u64 first_ui_process_network_request_id = 1ull << 62;

struct NavigationResponseBodyHandle {
    // This pair identifies a RequestServer transfer lease. It remains stable as the
    // response moves from the fetch worker through the UI process to the document host.
    int request_server_client_id { -1 };
    u64 request_server_request_id { 0 };
    // Selects the document host's client for adoption; empty selects the RequestServer with no site.
    // The UI process sets this when moving the response to the host's RequestServer.
    Optional<Utf16String> request_server_top_level_site;
    // The id DevTools knows the response's request by, under which the document host reports the rest of the body.
    Optional<u64> devtools_request_id;
};

using NavigationResponseBody = Variant<Empty, NavigationResponseBodyHandle, ByteBuffer>;

// The body of a response that a service worker gave the navigation's fetch event.
struct NavigationResponseBodyStream {
    // The bytes of the body that the Hub read from the channel.
    ByteBuffer bytes_read;
    // The channel the rest of the body arrives through.
    IPC::ChannelEnd<ServiceWorkerResponseBodySinkEndpoint> channel;
};

// The body of the response that the process creating a navigation's document gets, which can be a stream.
using NavigationDocumentResponseBody = Variant<Empty, NavigationResponseBodyHandle, ByteBuffer, NavigationResponseBodyStream>;

struct NavigationResponseDescriptor {
    // https://fetch.spec.whatwg.org/#concept-response-url
    Optional<URL::URL const&> url() const
    {
        if (url_list.is_empty())
            return {};
        return url_list.last();
    }

    Vector<URL::URL> url_list;
    u16 status { 200 };
    ByteString status_message;
    Vector<HTTP::Header> headers;
    bool timing_allow_passed { false };

    // https://fetch.spec.whatwg.org/#concept-response-cache-state
    Optional<Fetch::Infrastructure::ResponseCacheState> cache_state;

    // https://fetch.spec.whatwg.org/#response-redirect-taint
    Fetch::Infrastructure::RedirectTaint redirect_taint { Fetch::Infrastructure::RedirectTaint::SameOrigin };

    NavigationDocumentResponseBody body;

    // https://fetch.spec.whatwg.org/#concept-response-body-info
    // The sizes of a body held here, which the process creating the document cannot count itself.
    u64 encoded_body_size { 0 };
    u64 decoded_body_size { 0 };

    JsonValue webdriver_bidi_network_response;
};

struct NavigationFetchTimingInfoDescriptor {
    HighResolutionTime::DOMHighResTimeStamp start_time { 0 };
    HighResolutionTime::DOMHighResTimeStamp redirect_start_time { 0 };
    HighResolutionTime::DOMHighResTimeStamp redirect_end_time { 0 };
    HighResolutionTime::DOMHighResTimeStamp post_redirect_start_time { 0 };
    HighResolutionTime::DOMHighResTimeStamp final_service_worker_start_time { 0 };
    HighResolutionTime::DOMHighResTimeStamp final_network_request_start_time { 0 };
    HighResolutionTime::DOMHighResTimeStamp first_interim_network_response_start_time { 0 };
    HighResolutionTime::DOMHighResTimeStamp final_network_response_start_time { 0 };
    HighResolutionTime::DOMHighResTimeStamp end_time { 0 };
    Optional<Fetch::Infrastructure::ConnectionTimingInfo> final_connection_timing_info;
    Vector<String> server_timing_headers;
    bool render_blocking { false };
};

struct NavigationEnvironmentDescriptor {
    EnvironmentId id;
    URL::URL creation_url;
    Optional<URL::URL> top_level_creation_url;
    Optional<URL::Origin> top_level_origin;
    bool is_secure_context { false };
};

// The window of the initial about:blank document with this ID, which the new document reuses.
struct ReusedWindow {
    CrossProcessId document_id;
};

// The values that set up a new window's environment settings object.
struct NewWindow {
    bool has_reserved_environment { false };
    URL::URL top_level_creation_url;
    URL::Origin top_level_origin;
    Optional<u64> agent_cluster_id;
    CrossOriginIsolationMode cross_origin_isolation_mode { CrossOriginIsolationMode::None };
};

// https://html.spec.whatwg.org/multipage/document-lifecycle.html#initialise-the-document-object
// The results of the steps that initialize the canonical document, used by the agent creating its DOM.
struct DocumentInitialization {
    CrossProcessId document_id;
    URL::URL creation_url;
    URL::Origin origin;
    SandboxingFlagSet sandboxing_flags {};
    OpenerPolicy opener_policy;
    PermissionsPolicy::PermissionsPolicy permissions_policy;
    Vector<URL::Origin> internal_ancestor_origin_objects_list {};
    Optional<DOM::ContainerDocumentOrigins> container_document_origins {};

    Variant<ReusedWindow, NewWindow> window;
    EnvironmentId environment_id;

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-active-service-worker
    Optional<ServiceWorker::ServiceWorkerDescriptor> active_service_worker;
    bool agent_cluster_is_origin_keyed { false };
    Optional<u64> new_browsing_context_group_id;
    SandboxingFlagSet popup_sandboxing_flags {};

    Optional<URL::URL> referrer;
    Optional<HTTP::CacheMode> navigation_cache_mode;
    bool text_directive_user_activation { false };
    bool browsing_context_group_has_multiple_contexts { false };
    u16 redirect_count { 0 };

    // The files of the content scripts of extensions that go into the document, which the Hub chose for it.
    Vector<WebExtensions::ContentScriptsOfExtension> content_scripts {};
};

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#non-fetch-scheme-navigation-params
// The other inputs are in the population request and the navigable.
struct NonFetchSchemeNavigationParams {
    URL::URL url;
    URL::Origin initiator_origin;
};

using NavigationParamsNullOrError = Optional<Utf16String>;

}

namespace IPC {

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::OpenerPolicy const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::OpenerPolicy> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::NavigationResponseBodyHandle const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::NavigationResponseBodyHandle> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::NavigationResponseBodyStream const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::NavigationResponseBodyStream> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::NavigationResponseDescriptor const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::NavigationResponseDescriptor> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::Fetch::Infrastructure::ConnectionTimingInfo const&);

template<>
WEBCOMMON_API ErrorOr<Web::Fetch::Infrastructure::ConnectionTimingInfo> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::NavigationFetchTimingInfoDescriptor const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::NavigationFetchTimingInfoDescriptor> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::ReusedWindow const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::ReusedWindow> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::NewWindow const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::NewWindow> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::DocumentInitialization const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::DocumentInitialization> decode(Decoder&);

}
