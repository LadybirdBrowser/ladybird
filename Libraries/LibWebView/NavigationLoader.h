/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/JsonObject.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/String.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <AK/WeakPtr.h>
#include <AK/Weakable.h>
#include <LibHTTP/Cookie/Cookie.h>
#include <LibHTTP/Forward.h>
#include <LibHTTP/NetworkIsolationKey.h>
#include <LibRequests/Forward.h>
#include <LibRequests/Request.h>
#include <LibRequests/RequestTransferLease.h>
#include <LibURL/URL.h>
#include <LibWebCommon/ContentSecurityPolicy/Policy.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>
#include <LibWebView/NavigationParams.h>
#include <LibWebView/OngoingNavigation.h>
#include <LibWebView/PageCoverHold.h>
#include <LibWebView/PartitionedRequestServerClient.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/WebContentPage.h>
#include <time.h>

namespace WebView {

using NavigationResponseViolationReporter = Function<void(Web::ContentSecurityPolicy::Policy const&, Utf16FlyString const& directive_name, URL::URL const& resource)>;

// UI-process owner of navigation population state. It keeps the pending entry
// and response body alive while the document host is being selected.
class WEBVIEW_API NavigationLoader final
    : public RefCounted<NavigationLoader>
    , public Weakable<NavigationLoader> {
public:
    AK_ALLOC_WITH_KMALLOC;

    static NonnullRefPtr<NavigationLoader> create(Web::HTML::NavigationPopulationRequest request)
    {
        return adopt_ref(*new NavigationLoader(move(request)));
    }

    ~NavigationLoader();

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#process-a-navigate-response
    // The document the response creates: the params to create it from, and the origins its placement depends on.
    struct DocumentToPlace {
        NavigationParams const& navigation_params;
        URL::Origin const& resource_origin;
        Optional<URL::Origin> initiator_origin;
        bool is_navigation_error { false };
    };
    enum class IsNavigationFailure : bool {
        No,
        Yes,
    };
    DocumentToPlace choose_the_document(Web::HTML::NavigationDocumentContent, IsNavigationFailure);
    void did_place_document(CanonicalDocument const&, Web::HTML::DocumentInitialization);

    using PopulationCompletionSteps = Function<void(RefPtr<WebContentPage>)>;

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#attempt-to-populate-the-history-entry's-document
    [[nodiscard]] bool attempt_to_populate_the_history_entrys_document(CanonicalSessionHistoryEntry&, CanonicalNavigable&, WebContentPage& population_page, Optional<WebContentPage::SourceOfNavigation> const& source, AllowPOST, MayReadLocalFile, StartedInBrowserUI, PopulationCompletionSteps);
    void choose_page_to_populate(WebContentPage&);
    RefPtr<NavigationParamsCreation> const& navigation_params_creation() const { return m_navigation_params_creation; }
    // The URL that a server was asked for, if the navigation has too little of the response yet to go on.
    Optional<URL::URL const&> url_awaited_from_server() const;
    RefPtr<WebContentPage> const& page_to_populate() const { return m_page_to_populate; }
    RefPtr<CanonicalDocument> take_populated_document();
    CanonicalDocument const* populated_document() const { return m_populated_document; }
    CanonicalDocument* populated_document() { return m_populated_document; }
    // Whether the completed population left historyEntry's document null.
    bool creates_no_document() const { return !m_document_content.has_value(); }
    void cancel();
    // The origin of the document that started the navigation, if any.
    Optional<URL::Origin> const& source_origin() const { return m_source_origin; }
    // The origin of the document that created the history entry, which stays the same however often the entry is
    // populated, and the origin that content scripts match in place of an opaque one.
    Optional<URL::Origin> const& creator_origin() const { return m_creator_origin; }
    String const& creator_content_script_precursor() const { return m_creator_content_script_precursor; }

    // Building the response's descriptor left the end of its WebDriver BiDi events, in the context given, to the
    // process that takes the result. The loader reports that end as a fetch error if it lets go of the response first.
    void did_finish_navigation_params_creation(NavigationPopulationResult, Optional<String> webdriver_bidi_context);
    // Takes the response body of a navigation the UI process fetched through the client's request, which hold the body
    // until a host adopts it. The client stays connected while the loader holds the body.
    [[nodiscard]] bool acquire_response_body_fetched_through(RefPtr<PartitionedRequestServerClient>, RefPtr<Requests::Request>, HTTP::Cookie::SameSiteContext, Optional<HTTP::NetworkIsolationKey>);
    // The lease of the response body that RequestServer holds, which a download takes over, and the client holding it.
    struct ResponseBodyForDownload {
        Requests::RequestTransferLeaseKey transfer_lease;
        int owner_client_id { -1 };
        HTTP::Cookie::SameSiteContext same_site_context;
        Optional<HTTP::NetworkIsolationKey> network_isolation_key;
    };
    Optional<ResponseBodyForDownload> response_body_for_a_download() const;
    WeakPtr<Requests::Request> response_body_request() const { return m_response_body_request; }
    // The end of the response's WebDriver BiDi events, which the caller takes over reporting.
    struct WebDriverBiDiResponseEnd {
        String context;
        JsonObject network_response;
    };
    Optional<WebDriverBiDiResponseEnd> take_webdriver_bidi_response_end();
    // The download adopted the response body, which the loader no longer stops.
    void did_hand_response_body_to_a_download();
    bool has_reported_navigation_failed() const { return m_has_reported_navigation_failed; }
    // The error page of a response that a policy check blocks, reporting any CSP violations.
    [[nodiscard]] Optional<Web::HTML::NavigationErrorPage> check_whether_the_response_creates_its_document(CanonicalNavigable const&, NavigationResponseViolationReporter const&);
    // Moves the response to the document host's RequestServer for its top-level site, if different.
    void move_response_body_to(RequestServerSiteBindings const& host_bindings, Function<void(bool)> completion_steps);
    Optional<Requests::RequestTransferLeaseKey> const& response_body_transfer_lease() const { return m_response_body_transfer_lease; }
    // The host may adopt the response body once. The steps run once RequestServer has answered, or at once if there is
    // nothing to designate, and get false if RequestServer refused the host.
    void let_host_adopt_response_body(WebContentPage const& host, Function<void(bool)> steps);
    Web::HTML::NavigationPopulationRequest const& request() const { return m_request; }
    NavigationPopulationResult const& result() const;
    Web::HTML::HistoryEntryUpdates const& history_entry_updates() const { return result().history_entry_updates; }
    // The URL that the response came from after redirects, once it has one.
    Optional<URL::URL> response_url() const { return m_result.has_value() ? m_result->history_entry_updates.url : Optional<URL::URL> {}; }
    Web::HTML::NavigationPopulation take_population();
    // A host that refused the population before adopting its response body leaves the response's end to the loader.
    void did_refuse_handoff_before_adopting_response_body();
    void reclaim_response_body_after_failed_handoff();

private:
    explicit NavigationLoader(Web::HTML::NavigationPopulationRequest);

    struct ResponseBodyBytesToRead {
        u32 byte_count { 0 };
    };
    Variant<Web::HTML::NavigationResponseHandling, ResponseBodyBytesToRead> document_loading_result(Optional<ReadonlyBytes> resource_header) const;
    void load_document();
    void set_is_waiting_for_response_body(bool);
    void populate_document(Web::HTML::NavigationDocumentContent, IsNavigationFailure);
    void end_population_before_deciding_response_handling();
    void did_decide_response_handling(Web::HTML::NavigationResponseHandling, Requests::RequestTimingInfo const* = nullptr);
    NavigationParams create_navigation_params_for_inline_content(URL::URL const&, Web::HTML::SandboxingFlagSet) const;
    void did_acquire(bool succeeded);
    void set_response_body_callbacks(Requests::Request&);
    void did_designate_response_body_adopter(bool designated);
    Web::HTML::NavigationResponseBodyHandle* response_body_handle();
    void release_response_body();
    void finish_response_without_body(Requests::RequestTimingInfo const*, Optional<StringView> error = {});
    void report_webdriver_bidi_response_end(Optional<StringView> error, Requests::RequestTimingInfo const* = nullptr);
    bool navigation_response_is_current() const;
    void process_navigation_response();
    void did_create_navigation_params(NavigationPopulationResult);
    void attempt_to_create_a_non_fetch_scheme_document(URL::URL const&, URL::Origin const& initiator_origin);
    void hand_off_to_external_software(URL::URL const&, URL::Origin const& initiator_origin);
    void report_navigation_failed(URL::URL const&);
    void hand_response_body_to_document_host();
    void complete_population(RefPtr<WebContentPage>);
    void abandon_populated_document();

    Web::HTML::NavigationPopulationRequest m_request;
    URL::URL m_requested_url;
    Optional<NavigationPopulationResult> m_result;
    Optional<Web::HTML::NavigationDocumentContent> m_document_content;
    Optional<NavigationParams> m_inline_document_params;
    bool m_has_reported_navigation_failed { false };
    Optional<Web::HTML::DocumentInitialization> m_document_initialization;
    Optional<WebDriverBiDiResponseEnd> m_webdriver_bidi_response_end;
    Optional<WebDriverBiDiResponseEnd> m_handed_off_webdriver_bidi_response_end;
    RefPtr<Requests::Request> m_response_body_request;
    RefPtr<PartitionedRequestServerClient> m_response_body_client;
    RefPtr<RequestServerInstance> m_response_body_request_server;
    Optional<Requests::RequestTransferLeaseKey> m_response_body_transfer_lease;
    HTTP::Cookie::SameSiteContext m_same_site_context;
    Optional<HTTP::NetworkIsolationKey> m_network_isolation_key;
    // The top-level site of the document the response creates.
    Optional<Utf16String> m_top_level_site;
    bool m_response_body_was_handed_off { false };
    bool m_is_waiting_for_response_body { false };
    Function<void(bool)> m_completion_steps;
    Function<void(bool)> m_steps_after_adopter_designation;
    RefPtr<NavigationParamsCreation> m_navigation_params_creation;
    PopulationCompletionSteps m_population_completion_steps;
    WeakPtr<CanonicalNavigable> m_navigable;
    Web::HTML::CrossProcessId m_displayed_document_id {};
    OngoingNavigation m_expected_ongoing_navigation;
    RefPtr<CanonicalSessionHistoryEntry> m_entry;
    RefPtr<WebContentPage> m_population_page;
    // Whether the Hub found the source document's activation that the source snapshot claims.
    bool m_source_snapshot_has_transient_activation { false };
    Optional<Web::PageId> m_source_page_id;
    Optional<URL::Origin> m_source_origin;
    Optional<URL::Origin> m_creator_origin;
    String m_creator_content_script_precursor;
    RefPtr<CanonicalDocumentState> m_document_state;
    RefPtr<CanonicalDocument> m_populated_document;
    RefPtr<WebContentPage> m_page_to_populate;
    RefPtr<PageCoverHold> m_page_cover_hold;
};

// Reports a violation of a navigation response's policy in the process hosting the navigable's active document.
WEBVIEW_API NavigationResponseViolationReporter navigation_response_violation_reporter(CanonicalNavigable const&);

}
