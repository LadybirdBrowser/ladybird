/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibFetch/Fetch/Infrastructure/FetchTimingInfo.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebView/IsolationKey.h>
#include <LibWebView/NavigationRequest.h>
#include <LibWebView/SavedPage.h>
#include <LibWebView/ServiceWorkerNavigationBody.h>

namespace WebView {

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigation-params
// The Hub's result of creating navigation params, before selecting the destination document.
struct NavigationParams {
    RefPtr<Web::Fetch::Infrastructure::Request const> request;
    NonnullRefPtr<Web::Fetch::Infrastructure::Response const> response;
    Web::HTML::NavigationResponseBody response_body {};
    JsonValue webdriver_bidi_network_response {};
    RefPtr<Web::Fetch::Infrastructure::FetchTimingInfo const> fetch_timing_info;
    Web::HTML::OpenerPolicyEnforcementResult coop_enforcement_result;
    Optional<Web::HTML::NavigationEnvironmentDescriptor> reserved_environment;
    RefPtr<ReservedClientLifetime const> reserved_environment_lifetime {};
    RefPtr<ServiceWorkerNavigationBody> service_worker_response_body {};
    URL::Origin origin;
    NonnullRefPtr<Web::HTML::PolicyContainer const> policy_container;
    Web::HTML::SandboxingFlagSet final_sandboxing_flag_set {};
    Web::ReferrerPolicy::ReferrerPolicy iframe_element_referrer_policy { Web::ReferrerPolicy::ReferrerPolicy::EmptyString };
    Web::HTML::OpenerPolicy opener_policy;
    Optional<URL::URL> about_base_url;
    // The page that goes on in the document, which then loads nothing of the response.
    RefPtr<SavedPage> saved_page {};
};

// The navigation params and changes to the pending entry, before selecting what the response creates.
struct NavigationPopulationResult {
    Variant<Web::HTML::NavigationParamsNullOrError, NavigationParams, Web::HTML::NonFetchSchemeNavigationParams> navigation_params;
    Web::HTML::HistoryEntryUpdates history_entry_updates {};
    Optional<URL::URL> failed_url {};
    Optional<DocumentCreator> blob_url_creator {};
    bool was_canceled_by_embedder { false };
};

}
