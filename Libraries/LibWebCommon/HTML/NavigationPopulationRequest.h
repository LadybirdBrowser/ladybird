/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <LibGC/Forward.h>
#include <LibIPC/Forward.h>
#include <LibWebCommon/Bindings/Navigation.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/NavigationType.h>
#include <LibWebCommon/Export.h>
#include <LibWebCommon/HTML/DocumentLoading.h>
#include <LibWebCommon/HTML/NavigationParamsDescriptor.h>
#include <LibWebCommon/HTML/NavigationSourceSnapshot.h>
#include <LibWebCommon/HTML/SessionHistoryEntryDescriptor.h>
#include <LibWebCommon/HTML/TargetSnapshotParams.h>
#include <LibWebCommon/HTML/UserNavigationInvolvement.h>

namespace Web::HTML {

// The serializable values captured before entering the navigate algorithm's in-parallel steps.
// The UI process uses these to create the pending history entry after the unload check.
struct NavigationStartRequest {
    CrossProcessId navigable_id;
    URL::URL url;
    DocumentResource document_resource;
    Fetch::Infrastructure::RequestReferrerType request_referrer;
    ReferrerPolicy::ReferrerPolicy request_referrer_policy;
    URL::Origin initiator_origin;
    Optional<URL::URL> initiator_base_url;
    Utf16String navigable_target_name;
    NavigationSourceSnapshot source_snapshot_params;
    TargetSnapshotParams target_snapshot_params;
    ContentSecurityPolicy::Directives::NavigationType csp_navigation_type;
    Bindings::NavigationHistoryBehavior history_handling;
    UserNavigationInvolvement user_involvement;
    Utf16String navigation_id;
    StorageSerializationRecord classic_history_api_state;
    StorageSerializationRecord navigation_api_state;
    Utf16String navigation_api_key;
    Utf16String navigation_api_id;
    CrossProcessId directive_state_id;
    Optional<String> directive_state_value;
};

// The inputs to attempting to populate the history entry's document in the UI process.
struct NavigationPopulationRequest {
    CrossProcessId navigable_id;
    PendingSessionHistoryEntryDescriptor history_entry;
    NavigationSourceSnapshot source_snapshot_params;
    TargetSnapshotParams target_snapshot_params;
    ContentSecurityPolicy::Directives::NavigationType csp_navigation_type;
    Bindings::NavigationHistoryBehavior history_handling;
    UserNavigationInvolvement user_involvement;
    Optional<Utf16String> navigation_id;
    // navTimingType: "navigate" for a navigation, and what step 12.8.1 of apply the history step chose for a traversal.
    Bindings::NavigationTimingType navigation_timing_type;
};

struct NavigationResponseLoadsADocument {
    DocumentLoadingAlgorithm algorithm;
    String type;
};

struct NavigationResponseHandledAsADownload { };

struct NavigationResponseCreatesAnHTTPErrorPage { };

using NavigationResponseHandling = Variant<Empty, NavigationResponseLoadsADocument, NavigationResponseHandledAsADownload, NavigationResponseCreatesAnHTTPErrorPage>;

// The navigation params and changes to the pending entry, before selecting what the response creates.
struct NavigationPopulationResult {
    NavigationParamsVariantDescriptor navigation_params;
    Optional<URL::URL> redirected_url;
    bool redirect_replaced_fragment { false };
    Optional<StorageSerializationRecord> classic_history_api_state;
    Optional<SessionHistoryDocumentStateDescriptor> replacement_document_state;
    bool resource_cleared { false };
    Optional<HTTP::Cookie::SameSiteStatus> navigation_same_site_status {};
    NavigationResponseHandling response_handling {};
};

struct NavigationErrorPage {
    URL::URL failed_url;
    Utf16String message;
    bool report_navigation_failed { false };
};

struct NavigationPDFViewer {
    NavigationResponseDescriptor response;
    Optional<NavigationFetchTimingInfoDescriptor> fetch_timing_info;
};

using NavigationDocumentContent = Variant<NavigationResponseLoadsADocument, NavigationErrorPage, NavigationPDFViewer>;

struct NavigationDocument {
    Optional<Utf16String> navigation_id;
    DocumentInitialization initialization;
    NavigationResponseDescriptor response;
    Optional<NavigationFetchTimingInfoDescriptor> fetch_timing_info;
    SerializedPolicyContainer policy_container;
    ReferrerPolicy::ReferrerPolicy iframe_element_referrer_policy;
    Optional<URL::URL> about_base_url;
    NavigationDocumentContent content;
};

// The document and entry prepared by the UI process for the navigation and traversal task.
// A history job may have an entry to update even if the response created no document.
struct NavigationPopulation {
    CrossProcessId navigable_id;
    Optional<Utf16String> navigation_id;
    Bindings::NavigationTimingType navigation_timing_type;
    Bindings::NavigationHistoryBehavior history_handling;
    UserNavigationInvolvement user_involvement;
    PendingSessionHistoryEntryDescriptor history_entry;
    bool was_redirected { false };
    bool replace_fragment_directive { false };
    bool update_classic_history_api_state { false };
    bool resource_cleared { false };
    Optional<NavigationDocument> document;
};

WEBCOMMON_API NavigationPopulationRequest create_navigation_population_request(NavigationStartRequest, CrossProcessId document_state_id);
// Returns whether a redirect replaced the entry's fragment directive.
WEBCOMMON_API bool apply_navigation_population_result(NavigationPopulationRequest&, NavigationPopulationResult const&);

}

namespace IPC {

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::NavigationStartRequest const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::NavigationStartRequest> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::NavigationResponseLoadsADocument const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::NavigationResponseLoadsADocument> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::NavigationErrorPage const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::NavigationErrorPage> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::NavigationPDFViewer const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::NavigationPDFViewer> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::NavigationDocument const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::NavigationDocument> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::NavigationPopulation const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::NavigationPopulation> decode(Decoder&);

}

GC_UNTRACED_CAPTURE(Web::HTML::NavigationErrorPage);
GC_UNTRACED_CAPTURE(Web::HTML::NavigationResponseLoadsADocument);
