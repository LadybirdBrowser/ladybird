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
#include <LibRequests/Forward.h>
#include <LibRequests/Request.h>
#include <LibRequests/RequestTransferLease.h>
#include <LibURL/URL.h>
#include <LibWebCommon/ContentSecurityPolicy/Policy.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>
#include <LibWebView/NavigationRequestServerClient.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/WebContentPage.h>
#include <time.h>

namespace WebView {

enum class RedirectsUpdateEntry : bool {
    No,
    Yes,
};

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

    struct ResponseDocument {
        enum class Kind {
            Fetched,
            NavigationError,
            PDFViewer,
        };
        Kind kind { Kind::Fetched };
        Web::HTML::OpenerPolicyEnforcementResult coop_enforcement_result;
        URL::URL response_url;
        Optional<URL::URL> request_current_url;
        URL::Origin origin;
        Web::HTML::OpenerPolicy opener_policy;
        // The embedder policy of navigationParams's policy container.
        Web::HTML::EmbedderPolicy embedder_policy;
        Web::HTML::SandboxingFlagSet final_sandboxing_flag_set {};
        Web::ReferrerPolicy::ReferrerPolicy iframe_element_referrer_policy { Web::ReferrerPolicy::ReferrerPolicy::EmptyString };
        // The id of the navigation params' reserved environment, or of the window environment a process created the
        // document with before the UI process heard of it.
        Optional<Web::HTML::EnvironmentId> environment_id;
        Web::HTML::CrossProcessId document_id;
        // The permissions policy created for navigationParams in the UI process, if it handled them.
        Optional<Web::PermissionsPolicy::PermissionsPolicy> permissions_policy {};
        bool requests_oac { false };
    };
    Optional<ResponseDocument> response_document();
    void set_document(CanonicalDocument const&, CanonicalNavigable const&);

    using PopulationCompletionSteps = Function<void(RefPtr<WebContentPage>)>;

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#attempt-to-populate-the-history-entry's-document
    [[nodiscard]] bool attempt_to_populate_the_history_entrys_document(CanonicalSessionHistoryEntry&, CanonicalNavigable&, WebContentPage& population_page, Optional<WebContentPage::SourceOfNavigation> const& source, AllowPOST, MayReadLocalFile, RedirectsUpdateEntry, PopulationCompletionSteps);
    void choose_page_to_populate(WebContentPage&);
    RefPtr<NavigationParamsCreation> const& navigation_params_creation() const { return m_navigation_params_creation; }
    RefPtr<WebContentPage> const& page_to_populate() const { return m_page_to_populate; }
    RefPtr<CanonicalDocument> take_populated_document();
    void cancel();
    // The origin of the document that started the navigation, if any.
    Optional<URL::Origin> const& source_origin() const { return m_source_origin; }

    // Building the response's descriptor left the end of its WebDriver BiDi events, in the context given, to the
    // process that takes the result. The loader reports that end as a fetch error if it lets go of the response first.
    void did_finish_navigation_params_creation(Web::HTML::NavigationPopulationResult, Optional<String> webdriver_bidi_context);
    // Takes the response body of a navigation the UI process fetched through the client's request, which hold the body
    // until a host adopts it. The client stays connected while the loader holds the body.
    [[nodiscard]] bool acquire_response_body_fetched_through(RefPtr<NavigationRequestServerClient>, RefPtr<Requests::Request>, HTTP::Cookie::SameSiteContext);
    // The lease of the response body that RequestServer holds, which a download takes over, and the client holding it.
    struct ResponseBodyForDownload {
        Requests::RequestTransferLeaseKey transfer_lease;
        int owner_client_id { -1 };
        HTTP::Cookie::SameSiteContext same_site_context;
    };
    Optional<ResponseBodyForDownload> response_body_for_a_download() const;
    // The end of the response's WebDriver BiDi events, which the caller takes over reporting.
    struct WebDriverBiDiResponseEnd {
        String context;
        JsonObject network_response;
    };
    Optional<WebDriverBiDiResponseEnd> take_webdriver_bidi_response_end();
    // The download adopted the response body, which the loader no longer stops.
    void did_hand_response_body_to_a_download();
    void create_the_permissions_policy(CanonicalNavigable const&);
    // Makes the navigation params null if the response fails a check that keeps it from creating its document,
    // reporting the violations of the response's Content Security Policy that it finds.
    void check_whether_the_response_creates_its_document(CanonicalNavigable const&, NavigationResponseViolationReporter const&);
    // Moves the response to the document host's RequestServer for its top-level site, if different.
    void move_response_body_to(RequestServerSiteBindings const& host_bindings, Function<void(bool)> completion_steps);
    Optional<Requests::RequestTransferLeaseKey> const& response_body_transfer_lease() const { return m_response_body_transfer_lease; }
    // The host may adopt the response body once. The steps run once RequestServer has answered, or at once if there is
    // nothing to designate, and get false if RequestServer refused the host.
    void let_host_adopt_response_body(WebContentPage const& host, Function<void(bool)> steps);
    Web::HTML::NavigationPopulationRequest const& request() const { return m_request; }
    Web::HTML::NavigationPopulationResult const& result() const;
    Web::HTML::NavigationPopulation take_population();
    void reclaim_response_body_after_failed_handoff();

private:
    explicit NavigationLoader(Web::HTML::NavigationPopulationRequest);

    struct ResponseBodyBytesToRead {
        u32 byte_count { 0 };
    };
    Variant<Web::HTML::NavigationResponseHandling, ResponseBodyBytesToRead> determine_response_handling(Optional<ReadonlyBytes> resource_header) const;
    void decide_response_handling();
    bool is_no_longer_the_ongoing_navigation() const;
    void end_population_before_deciding_response_handling();
    void did_decide_response_handling(Web::HTML::NavigationResponseHandling, Requests::RequestTimingInfo const* = nullptr);
    bool response_uses_the_pdf_viewer() const;
    Web::HTML::NavigationParamsDescriptor create_navigation_params_for_inline_content(URL::URL const&, Web::HTML::SandboxingFlagSet) const;
    void did_acquire(bool succeeded);
    void set_response_body_callbacks(Requests::Request&);
    void did_designate_response_body_adopter(bool designated);
    Web::HTML::NavigationResponseBodyHandle* response_body_handle();
    void release_response_body();
    void finish_response_without_body(Requests::RequestTimingInfo const*);
    void save_request_referrer(Web::HTML::NavigationParamsDescriptor const&);
    void report_webdriver_bidi_response_end(Optional<StringView> error, Requests::RequestTimingInfo const* = nullptr);
    void did_create_navigation_params(Web::HTML::NavigationPopulationResult);
    void attempt_to_create_a_non_fetch_scheme_document(URL::URL const&, URL::Origin const& initiator_origin);
    void queue_population_task();
    void complete_population(RefPtr<WebContentPage>);
    void abandon_populated_document();

    Web::HTML::NavigationPopulationRequest m_request;
    Optional<Web::HTML::NavigationPopulationResult> m_result;
    Optional<Web::HTML::NavigationDocumentContent> m_document_content;
    Optional<Web::HTML::NavigationParamsDescriptor> m_inline_document_params;
    Web::HTML::CrossProcessId m_document_id;
    bool m_replace_fragment_directive { false };
    Optional<WebDriverBiDiResponseEnd> m_webdriver_bidi_response_end;
    RefPtr<Requests::Request> m_response_body_request;
    RefPtr<NavigationRequestServerClient> m_response_body_client;
    RefPtr<RequestServerInstance> m_response_body_request_server;
    Optional<Requests::RequestTransferLeaseKey> m_response_body_transfer_lease;
    HTTP::Cookie::SameSiteContext m_same_site_context;
    // The top-level site of the document the response creates.
    Optional<Utf16String> m_top_level_site;
    bool m_response_body_was_handed_off { false };
    Function<void(bool)> m_completion_steps;
    Function<void(bool)> m_steps_after_adopter_designation;
    RefPtr<NavigationParamsCreation> m_navigation_params_creation;
    PopulationCompletionSteps m_population_completion_steps;
    WeakPtr<CanonicalNavigable> m_navigable;
    RefPtr<CanonicalSessionHistoryEntry> m_entry;
    RefPtr<WebContentPage> m_population_page;
    RefPtr<WebContentPage> m_source_page;
    Optional<URL::Origin> m_source_origin;
    RedirectsUpdateEntry m_redirects_update_entry { RedirectsUpdateEntry::Yes };
    RefPtr<CanonicalDocumentState> m_document_state;
    RefPtr<CanonicalDocument> m_populated_document;
    RefPtr<WebContentPage> m_page_to_populate;
};

// Reports a violation of a navigation response's policy in the process hosting the navigable's active document.
WEBVIEW_API NavigationResponseViolationReporter navigation_response_violation_reporter(CanonicalNavigable const&);

}
