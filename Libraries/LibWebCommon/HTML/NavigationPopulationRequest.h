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
#include <LibWebCommon/HTML/HistoryHandlingBehavior.h>
#include <LibWebCommon/HTML/NavigationParamsDescriptor.h>
#include <LibWebCommon/HTML/NavigationSourceSnapshot.h>
#include <LibWebCommon/HTML/SessionHistoryEntryDescriptor.h>
#include <LibWebCommon/HTML/TargetSnapshotParams.h>
#include <LibWebCommon/HTML/UserNavigationInvolvement.h>

namespace Web::HTML {

struct JavaScriptURLTarget {
    CrossProcessId document_id;
    TargetSnapshotParams target_snapshot_params;
};

// The serializable values captured before entering the navigate algorithm's in-parallel steps.
// The UI process uses these to create the pending history entry after the unload check.
struct NavigationStartRequest {
    DocumentResource document_resource;
    ReferrerPolicy::ReferrerPolicy request_referrer_policy;
    // NB: The Hub takes this from its record of the source document. It does not cross IPC.
    URL::Origin initiator_origin;
    Optional<URL::URL> initiator_base_url;
    NavigationSourceSnapshot source_snapshot_params;
    TargetSnapshotParams target_snapshot_params;
    ContentSecurityPolicy::Directives::NavigationType csp_navigation_type;
    HistoryHandlingBehavior history_handling;
    UserNavigationInvolvement user_involvement;
    // Whether the navigating process already checked if unloading is canceled, which it does where no document could
    // show an unload prompt.
    bool checked_if_unloading_is_canceled { false };
};

// The inputs to attempting to populate the history entry's document in the UI process.
struct NavigationPopulationRequest {
    CrossProcessId navigable_id;
    PendingSessionHistoryEntryDescriptor history_entry;
    NavigationSourceSnapshot source_snapshot_params;
    TargetSnapshotParams target_snapshot_params;
    ContentSecurityPolicy::Directives::NavigationType csp_navigation_type;
    HistoryHandlingBehavior history_handling;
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

struct NavigationResponseCreatesAnHTTPErrorPage {
    bool response_is_empty { false };
};

using NavigationResponseHandling = Variant<Empty, NavigationResponseLoadsADocument, NavigationResponseHandledAsADownload, NavigationResponseCreatesAnHTTPErrorPage>;

struct NavigationErrorPage {
    URL::URL failed_url;
    Utf16String message;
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
    Optional<URL::URL> about_base_url;
    NavigationDocumentContent content;
};

// Whether a process that failed a population adopted its response body, which makes it report the response's end.
enum class ResponseBodyAdopted : bool {
    No,
    Yes,
};

// The document and entry prepared by the UI process for the navigation and traversal task.
// A history job may have an entry to update even if the response created no document.
struct NavigationPopulation {
    CrossProcessId navigable_id;
    Optional<Utf16String> navigation_id;
    Bindings::NavigationTimingType navigation_timing_type;
    HistoryHandlingBehavior history_handling;
    UserNavigationInvolvement user_involvement;
    Optional<NavigationDocument> document;
};

WEBCOMMON_API Optional<String> remove_the_fragment_directive(URL::URL&);
WEBCOMMON_API NavigationPopulationRequest create_navigation_population_request(CrossProcessId navigable_id, URL::URL, Utf16String navigation_id, NavigationStartRequest, CrossProcessId document_state_id, Utf16String navigable_target_name);

}

namespace IPC {

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::JavaScriptURLTarget const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::JavaScriptURLTarget> decode(Decoder&);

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
