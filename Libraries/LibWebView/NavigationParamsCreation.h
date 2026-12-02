/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/Weakable.h>
#include <LibFetch/Fetch/Infrastructure/ClientContextSnapshot.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibWebCommon/ContentSecurityPolicy/RemoteViolationDirective.h>
#include <LibWebCommon/HTML/CrossOrigin/OpenerPolicy.h>
#include <LibWebCommon/HTML/CrossOrigin/OpenerPolicyEnforcementResult.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>
#include <LibWebView/NavigationFetch.h>

namespace WebView {

// Whether a navigation may send the POST resource of its entry's document state again.
enum class AllowPOST : u8 {
    No,
    Yes,
};

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#attempt-to-populate-the-history-entry's-document
// https://html.spec.whatwg.org/multipage/browsing-the-web.html#create-navigation-params-by-fetching
// Creates the navigation params of a navigation in the UI process, by fetching if its URL's scheme is a fetch scheme.
// The navigable must outlive it.
class WEBVIEW_API NavigationParamsCreation final
    : public RefCounted<NavigationParamsCreation>
    , public Weakable<NavigationParamsCreation> {
public:
    AK_ALLOC_WITH_KMALLOC;

    using CompletionSteps = Function<void(Web::HTML::NavigationPopulationResult)>;

    // Reports a violation of the directive of the policy at the index in a document's CSP list, for the URL.
    using ViolationReporter = Function<void(Web::ContentSecurityPolicy::RemoteViolationDirective, u64 policy_index, URL::URL const&)>;
    // The steps that run in the processes of the source document and of the navigable's container document.
    struct OtherProcessSteps {
        ViolationReporter report_source_violation;
        ViolationReporter report_container_document_violation;
        // Sets the pending resource-timing start time of the navigable's container, an iframe, to null, if it is for the
        // navigation with the id.
        Function<void(Utf16String const& navigation_id)> clear_container_pending_resource_timing_start_time;
        // Takes the text directive user activation of the navigable's active document, and gives it to the steps.
        Function<void(Function<void(bool)>)> take_text_directive_user_activation;
    };

    // The source client context is what the UI process recorded of the environment the request's fetch client names,
    // if it names one. Returns null for a navigation that fetches whose fetch client has no such record.
    static RefPtr<NavigationParamsCreation> start(BrowsingSession&, CanonicalNavigable&, Web::HTML::NavigationPopulationRequest const&, RefPtr<Web::Fetch::Infrastructure::ClientContextSnapshot const> source_client_context, AllowPOST, OtherProcessSteps, NonnullRefPtr<NavigationNetworkLoader>, CompletionSteps);

    ~NavigationParamsCreation();

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#non-fetch-scheme-navigation-params
    // The other inputs are in the population request and the navigable.
    struct NonFetchSchemeNavigationParams {
        URL::URL url;
        URL::Origin initiator_origin;
    };
    Optional<NonFetchSchemeNavigationParams> const& non_fetch_scheme_navigation_params() const { return m_non_fetch_scheme_navigation_params; }

    // The client of the latest request, which holds the response body once the navigation params name one.
    RefPtr<NavigationRequestServerClient> response_body_client() const { return m_network_loader->client(); }
    // The RequestServer request the response body arrives through, once the navigation params name one.
    RefPtr<Requests::Request> response_body_request() const;
    // The same-site context of the navigation's request, which a download of the response resumes with.
    HTTP::Cookie::SameSiteContext same_site_context() const;

    // Stops creating the navigation params unless the completion steps have run. They do not run after it.
    void cancel();

    // While the fetch waits for a response, a change of the navigable's ongoing navigation away from the request's
    // navigation stops it, and the completion steps run with null navigation params.
    void ongoing_navigation_changed();

private:
    NavigationParamsCreation(BrowsingSession&, CanonicalNavigable&, Web::HTML::NavigationPopulationRequest const&, AllowPOST, OtherProcessSteps, NonnullRefPtr<NavigationNetworkLoader>, CompletionSteps);

    ErrorOr<void> create_the_navigation_params(RefPtr<Web::Fetch::Infrastructure::ClientContextSnapshot const> source_client_context);
    void continue_in_parallel();
    void create_navigation_params_from_a_srcdoc_resource();
    ErrorOr<void> create_navigation_params_by_fetching(RefPtr<Web::Fetch::Infrastructure::ClientContextSnapshot const> source_client_context);
    void fetch_the_next_response();
    void continue_after_response();
    bool should_the_request_be_blocked_by_content_security_policy();
    void report_violation_of_request(Web::ContentSecurityPolicy::RequestViolation const&);
    void report_transport_activity(Web::Fetch::Engine::Event::TransportActivity const&);
    void process_response(NonnullRefPtr<Web::Fetch::Infrastructure::Response const> const&, Web::Fetch::Engine::LocalBodyPresentation);
    NonnullRefPtr<Web::HTML::PolicyContainer> create_a_policy_container_from_a_fetch_response(Web::Fetch::Infrastructure::Response const&, bool environment_is_a_non_secure_context) const;
    void finish();

    NonnullRefPtr<BrowsingSession> m_session;
    CanonicalNavigable& m_navigable;
    Web::HTML::NavigationPopulationRequest m_population_request;
    NonnullRefPtr<NavigationNetworkLoader> m_network_loader;
    OtherProcessSteps m_other_process_steps;
    AllowPOST m_allow_POST { AllowPOST::Yes };
    CompletionSteps m_completion_steps;

    RefPtr<Web::Fetch::Infrastructure::Request> m_request;
    RefPtr<NavigationFetch> m_fetch;
    RefPtr<Web::Fetch::Infrastructure::Response const> m_response;
    Web::Fetch::Engine::LocalBodyPresentation m_response_body { Web::Fetch::Engine::NullBody {} };
    Optional<Web::HTML::EnvironmentId> m_reserved_client_id;
    Optional<Web::HTML::OpenerPolicyEnforcementResult> m_coop_enforcement_result;
    RefPtr<Web::HTML::PolicyContainer const> m_response_policy_container;
    Web::HTML::SandboxingFlagSet m_final_sandbox_flags {};
    Optional<URL::Origin> m_response_origin;
    Web::HTML::OpenerPolicy m_response_coop;
    ErrorOr<Optional<URL::URL>> m_location_url { OptionalNone {} };
    URL::URL m_current_url;
    Web::HTML::NavigationPopulationResult m_result;
    Optional<NonFetchSchemeNavigationParams> m_non_fetch_scheme_navigation_params;
    // The ids DevTools knows the navigation's RequestServer requests by.
    HashMap<Web::Fetch::Engine::TransportId, u64> m_devtools_request_ids;
    bool m_cancelled { false };
};

}
