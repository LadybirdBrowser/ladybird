/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibHTTP/Cache/CacheMode.h>
#include <LibHTTP/Cookie/Cookie.h>
#include <LibURL/URL.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/NavigationType.h>
#include <LibWebCommon/ContentSecurityPolicy/PolicyList.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/RequestReferrer.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebCommon/HTML/UserAgentInitiated.h>
#include <LibWebCommon/HTML/UserNavigationInvolvement.h>
#include <LibWebCommon/ReferrerPolicy/ReferrerPolicy.h>

namespace Web::HTML {

// A POST resource's request body, and the `Content-Type` of the request that carries it.
struct NavigationRequestPOSTResource {
    ByteBuffer request_body;
    String request_content_type;
};

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-2
// What creating a navigation's request reads of the session history entry's document state.
struct NavigationRequestDocumentState {
    Fetch::Infrastructure::RequestReferrerType request_referrer;
    ReferrerPolicy::ReferrerPolicy request_referrer_policy;
    Optional<URL::Origin> initiator_origin;
    Optional<NavigationRequestPOSTResource> post_resource;
    bool reload_pending { false };
    bool reload_bypasses_cache { false };
    HTTP::Cookie::SameSiteStatus navigation_same_site_status { HTTP::Cookie::SameSiteStatus::CrossSite };
    bool ever_populated { false };
    UserAgentInitiated user_agent_initiated { UserAgentInitiated::No };
};

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#source-snapshot-params
// What creating a navigation's request reads of its source snapshot params.
struct NavigationRequestSource {
    Optional<Fetch::Infrastructure::Request::ClientType> fetch_client;
    NonnullRefPtr<PolicyContainer const> source_policy_container;
    bool has_transient_activation { false };
    bool text_directive_user_activation { false };
    bool browsing_context_group_has_multiple_contexts { false };
};

// What creating a navigation's request reads of the container of the navigable it navigates.
struct NavigationRequestContainer {
    Utf16FlyString local_name;
    bool fetch_client_is_container_document { false };
    ContentSecurityPolicy::PolicyList container_document_csp_list;
};

// What creating a navigation's request reads of the navigable it navigates.
struct NavigationRequestNavigable {
    CrossProcessId id;
    CrossProcessId top_level_traversable_id;
    bool is_top_level_traversable { false };
    EnvironmentId active_document_settings_object_id;

    // The cache mode the container's node document loads with, if the navigable has a parent.
    Optional<HTTP::CacheMode> container_document_cache_mode_while_loading;

    Optional<NavigationRequestContainer> container;
};

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#create-navigation-params-by-fetching
// The steps that create the navigation's request.
FETCH_API NonnullRefPtr<Fetch::Infrastructure::Request> create_a_navigation_request(
    URL::URL const& entry_url,
    NavigationRequestDocumentState const& document_state,
    NavigationRequestSource const&,
    NavigationRequestNavigable const&,
    Optional<Utf16String> const& navigation_id,
    ContentSecurityPolicy::Directives::NavigationType,
    UserNavigationInvolvement);

}
