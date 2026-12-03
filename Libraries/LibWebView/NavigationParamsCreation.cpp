/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibFetch/ContentSecurityPolicy/Directives/DirectiveOperations.h>
#include <LibFetch/ContentSecurityPolicy/RequestViolation.h>
#include <LibFetch/Fetch/Engine/NetworkTransportHandle.h>
#include <LibFetch/Fetch/Engine/WholeBodyRead.h>
#include <LibFetch/Fetch/Fetching/Checks.h>
#include <LibFetch/Fetch/Infrastructure/FetchTimingInfo.h>
#include <LibFetch/HTML/PolicyContainerFromFetchResponse.h>
#include <LibWebCommon/ContentSecurityPolicy/Policy.h>
#include <LibWebCommon/Fetch/Infrastructure/URL.h>
#include <LibWebCommon/HTML/BrowsingContext.h>
#include <LibWebCommon/HTML/CrossOrigin/OpenerPolicyEnforcement.h>
#include <LibWebCommon/HTML/POSTResource.h>
#include <LibWebCommon/HTML/SerializationRecords.h>
#include <LibWebView/Application.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/NavigationParamsCreation.h>
#include <LibWebView/NavigationRequest.h>
#include <LibWebView/ViewImplementation.h>

namespace WebView {

RefPtr<NavigationParamsCreation> NavigationParamsCreation::start(BrowsingSession& session, CanonicalNavigable& navigable, Web::HTML::NavigationPopulationRequest const& request, RefPtr<Web::Fetch::Infrastructure::ClientContextSnapshot const> source_client_context, AllowPOST allow_POST, OtherProcessSteps other_process_steps, NonnullRefPtr<NavigationNetworkLoader> network_loader, CompletionSteps completion_steps)
{
    auto creation = adopt_ref(*new NavigationParamsCreation(session, navigable, request, allow_POST, move(other_process_steps), move(network_loader), move(completion_steps)));
    if (creation->create_the_navigation_params(move(source_client_context)).is_error())
        return {};

    // NB: The steps run in parallel, so the fetch starts, and the completion steps run, only once the caller holds the
    //     creation.
    Core::deferred_invoke([weak_creation = creation->make_weak_ptr()] {
        if (auto creation = weak_creation.strong_ref(); creation && !creation->m_cancelled)
            creation->continue_in_parallel();
    });
    return creation;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#attempt-to-populate-the-history-entry's-document
ErrorOr<void> NavigationParamsCreation::create_the_navigation_params(RefPtr<Web::Fetch::Infrastructure::ClientContextSnapshot const> source_client_context)
{
    auto const& entry = m_population_request.history_entry;

    // 4. If navigationParams is null:
    // 1. If documentResource is a string, then set navigationParams to the result of creating navigation params from a
    //    srcdoc resource given entry, navigable, targetSnapshotParams, userInvolvement, navigationId, and navTimingType.
    if (entry.document_state.resource.has<Utf16String>()) {
        create_navigation_params_from_a_srcdoc_resource();
        return {};
    }

    // 2. Otherwise, if all of the following are true:
    //    - entry's URL's scheme is a fetch scheme; and
    //    - documentResource is null, or allowPOST is true and documentResource's request body is not failure,
    //    then set navigationParams to the result of creating navigation params by fetching given entry, navigable,
    //    sourceSnapshotParams, targetSnapshotParams, cspNavigationType, userInvolvement, navigationId, and
    //    navTimingType.
    if (Web::Fetch::Infrastructure::is_fetch_scheme(entry.url.scheme())) {
        auto const* post_resource = entry.document_state.resource.get_pointer<Web::HTML::POSTResource>();
        if (!post_resource || (m_allow_POST == AllowPOST::Yes && post_resource->request_body.has_value()))
            return create_navigation_params_by_fetching(move(source_client_context));

        // NB: Otherwise, navigationParams stays null.
        return {};
    }

    // 3. Otherwise, if entry's URL's scheme is not a fetch scheme, then set navigationParams to a new non-fetch scheme
    //    navigation params, with
    //    id: navigationId
    //    navigable: navigable
    //    URL: entry's URL
    //    target snapshot sandboxing flags: targetSnapshotParams's sandboxing flags
    //    source snapshot has transient activation: sourceSnapshotParams's has transient activation
    //    initiator origin: entry's document state's initiator origin
    //    navigation timing type: navTimingType
    //    user involvement: userInvolvement
    // NB: Only a traversable's first entry has no initiator origin, and an opaque one stands in for it.
    m_result.navigation_params = Web::HTML::NonFetchSchemeNavigationParamsDescriptor {
        .id = m_population_request.navigation_id.is_empty() ? Optional<Utf16String> {} : Optional<Utf16String> { m_population_request.navigation_id },
        .navigable_id = m_navigable.id(),
        .url = entry.url,
        .target_snapshot_sandboxing_flags = m_population_request.target_snapshot_params.sandboxing_flags,
        .source_snapshot_has_transient_activation = m_population_request.source_snapshot_params.has_transient_activation,
        .initiator_origin = entry.document_state.initiator_origin.value_or_lazy_evaluated([] { return URL::Origin::create_opaque(); }),
        .navigation_timing_type = m_population_request.navigation_timing_type,
        .user_involvement = m_population_request.user_involvement,
    };
    return {};
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#create-navigation-params-by-fetching
ErrorOr<void> NavigationParamsCreation::create_navigation_params_by_fetching(RefPtr<Web::Fetch::Infrastructure::ClientContextSnapshot const> source_client_context)
{
    // NB: Steps 1 to 13 create the request.
    m_request = TRY(create_a_navigation_request(m_navigable, m_population_request, move(source_client_context)));

    // 14. Let coopEnforcementResult be a new opener policy enforcement result, with
    //     url: navigable's active document's URL
    //     origin: navigable's active document's origin
    //     opener policy: navigable's active document's opener policy
    //     current context is navigation source: true if navigable's active document's origin is same origin with
    //                                           entry's document state's initiator origin otherwise false
    auto const& active_document = m_navigable.active_document();
    auto const& initiator_origin = m_population_request.history_entry.document_state.initiator_origin;
    m_coop_enforcement_result = Web::HTML::OpenerPolicyEnforcementResult {
        .url = m_navigable.active_document_url(),
        .origin = active_document.origin(),
        .opener_policy = active_document.opener_policy(),
        .current_context_is_navigation_source = initiator_origin.has_value() && active_document.origin().is_same_origin(*initiator_origin),
    };

    // 19. Let currentURL be request's current URL.
    m_current_url = m_request->current_url();

    // NB: Step 21's loop starts once the caller holds the creation.
    return {};
}

void NavigationParamsCreation::continue_in_parallel()
{
    // A fetch creates the navigation params from its response. Otherwise, step 4 has created them.
    if (!m_request) {
        auto completion_steps = move(m_completion_steps);
        completion_steps(move(m_result));
        return;
    }

    // https://wicg.github.io/scroll-to-text-fragment/#restricting-the-text-fragment
    // Set request's text directive user activation to navigable's active document's text directive user activation.
    // Set navigable's active document's text directive user activation to false.
    // NB: The process hosting navigable's active document takes it, and the fetch starts once it has.
    auto& take = m_other_process_steps.take_text_directive_user_activation;
    if (!take) {
        fetch_the_next_response();
        return;
    }
    take([weak_this = make_weak_ptr()](bool text_directive_user_activation) {
        auto self = weak_this.strong_ref();
        if (!self || self->m_cancelled)
            return;
        self->m_request->set_text_directive_user_activation(text_directive_user_activation);
        self->fetch_the_next_response();
    });
}

static Web::HTML::NavigationPopulationResult null_navigation_population_result()
{
    return {
        .navigation_params = Web::HTML::NavigationParamsNullOrError {},
        .redirected_url = {},
        .redirect_replaced_fragment = false,
        .classic_history_api_state = {},
        .replacement_document_state = {},
        .resource_cleared = false,
        .navigation_same_site_status = {},
        .inline_content_origin = {},
        .pdf_viewer_origin = {},
        .document_id = {},
    };
}

NavigationParamsCreation::NavigationParamsCreation(BrowsingSession& session, CanonicalNavigable& navigable, Web::HTML::NavigationPopulationRequest const& request, AllowPOST allow_POST, OtherProcessSteps other_process_steps, NonnullRefPtr<NavigationNetworkLoader> network_loader, CompletionSteps completion_steps)
    : m_session(session)
    , m_navigable(navigable)
    , m_population_request(request)
    , m_network_loader(move(network_loader))
    , m_other_process_steps(move(other_process_steps))
    , m_allow_POST(allow_POST)
    , m_completion_steps(move(completion_steps))
    , m_result(null_navigation_population_result())
{
}

NavigationParamsCreation::~NavigationParamsCreation()
{
    cancel();
}

HTTP::Cookie::SameSiteContext NavigationParamsCreation::same_site_context() const
{
    return m_request ? m_request->same_site_context() : HTTP::Cookie::SameSiteContext {};
}

RefPtr<Requests::Request> NavigationParamsCreation::response_body_request() const
{
    if (!m_response || !m_response->network_transport().has_value())
        return {};
    return m_response->network_transport()->handle->request();
}

void NavigationParamsCreation::cancel()
{
    if (m_cancelled || !m_completion_steps)
        return;
    m_cancelled = true;
    if (m_fetch)
        m_fetch->cancel();
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#create-navigation-params-by-fetching
void NavigationParamsCreation::ongoing_navigation_changed()
{
    if (m_cancelled || !m_completion_steps || m_response || m_population_request.navigation_id.is_empty())
        return;

    // 21.7. Wait until either response is non-null, or navigable's ongoing navigation changes to no longer equal
    //       navigationId. If the latter condition occurs, then abort fetchController, and return.
    if (m_navigable.ongoing_navigation_id() == m_population_request.navigation_id)
        return;
    m_cancelled = true;
    if (m_fetch)
        m_fetch->cancel();

    // NB: Returning nothing makes the caller's navigationParams null.
    auto completion_steps = move(m_completion_steps);
    completion_steps(null_navigation_population_result());
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#create-navigation-params-from-a-srcdoc-resource
void NavigationParamsCreation::create_navigation_params_from_a_srcdoc_resource()
{
    auto const& entry = m_population_request.history_entry;
    auto const& target_snapshot_params = m_population_request.target_snapshot_params;

    // 1. Let documentResource be entry's document state's resource.
    auto const& document_resource = entry.document_state.resource.get<Utf16String>();

    // 2. Let response be a new response with
    //    URL: about:srcdoc
    //    header list: (`Content-Type`, `text/html`)
    //    body: the UTF-8 encoding of documentResource, as a body
    // AD-HOC: Label the body as UTF-8, matching other engines. Otherwise the encoding sniffing algorithm may decode it
    //         with another encoding.
    auto response_url = URL::about_srcdoc();
    auto document_resource_utf8 = MUST(document_resource.utf16_view().to_utf8());
    Web::HTML::NavigationResponseDescriptor response {
        .url_list = { response_url },
        .status = 200,
        .status_message = {},
        .headers = { { "Content-Type"sv, "text/html;charset=utf-8"sv } },
        .timing_allow_passed = false,
        .cache_state = {},
        .navigation_timing_allow_values_list = {},
        .redirect_taint = Web::Fetch::Infrastructure::RedirectTaint::SameOrigin,
        .body = MUST(ByteBuffer::copy(document_resource_utf8.bytes())),
        .encoded_body_size = 0,
        .decoded_body_size = 0,
        .webdriver_bidi_network_response = {},
    };

    // 3. Let responseOrigin be the result of determining the origin given response's URL, targetSnapshotParams's
    //    sandboxing flags, and entry's document state's origin.
    // AD-HOC: Determining the origin asserts that sourceOrigin is non-null for about:srcdoc, which an entry whose
    //         document state's origin is null does not uphold. Such a document gets a new opaque origin.
    auto response_origin = entry.document_state.origin.has_value()
        ? Web::HTML::determine_the_origin(response_url, target_snapshot_params.sandboxing_flags, entry.document_state.origin)
        : URL::Origin::create_opaque();

    // 4. Let coop be a new opener policy.
    Web::HTML::OpenerPolicy coop {};

    // 5. Let coopEnforcementResult be a new opener policy enforcement result with
    //    url: response's URL
    //    origin: responseOrigin
    //    opener policy: coop
    Web::HTML::OpenerPolicyEnforcementResult coop_enforcement_result {
        .url = response_url,
        .origin = response_origin,
        .opener_policy = coop,
    };

    // 6. Let policyContainer be the result of determining navigation params policy container given response's URL,
    //    entry's document state's history policy container, null, navigable's container document's policy container,
    //    and null.
    // NB: Only an iframe's srcdoc attribute navigates a child navigable to about:srcdoc. A top-level traversable, which
    //     has no container document, is navigated to one to show HTML from the browser, and gets a new policy container
    //     unless its entry has a history policy container.
    RefPtr<Web::HTML::PolicyContainer const> history_policy_container;
    if (auto const* serialized = entry.document_state.history_policy_container.get_pointer<Web::HTML::SerializedPolicyContainer>())
        history_policy_container = Web::HTML::create_a_policy_container_from_serialized_policy_container(*serialized);
    RefPtr<Web::HTML::PolicyContainer const> container_document_policy_container;
    if (auto const& hosted_state = m_navigable.hosted_state(); m_navigable.parent() && hosted_state.has_value())
        container_document_policy_container = Web::HTML::create_a_policy_container_from_serialized_policy_container(hosted_state->container.document_policy_container);
    auto policy_container = history_policy_container || container_document_policy_container
        ? Web::HTML::determine_navigation_params_policy_container(response_url, history_policy_container, {}, container_document_policy_container, {})
        : Web::HTML::PolicyContainer::create();

    // 7. Return a new navigation params, with
    //    id: navigationId
    //    navigable: navigable
    //    request: null
    //    response: response
    //    fetch controller: null
    //    commit early hints: null
    //    COOP enforcement result: coopEnforcementResult
    //    reserved environment: null
    //    origin: responseOrigin
    //    policy container: policyContainer
    //    final sandboxing flag set: targetSnapshotParams's sandboxing flags
    //    iframe element referrer policy: targetSnapshotParams's iframe element referrer policy
    //    opener policy: coop
    //    navigation timing type: navTimingType
    //    about base URL: entry's document state's about base URL
    //    user involvement: userInvolvement
    m_result.navigation_params = Web::HTML::NavigationParamsDescriptor {
        .id = m_population_request.navigation_id.is_empty() ? Optional<Utf16String> {} : Optional<Utf16String> { m_population_request.navigation_id },
        .navigable_id = m_navigable.id(),
        .request = {},
        .response = move(response),
        .fetch_timing_info = {},
        .coop_enforcement_result = move(coop_enforcement_result),
        .reserved_environment = {},
        .origin = move(response_origin),
        .policy_container = policy_container->serialize(),
        .final_sandboxing_flag_set = target_snapshot_params.sandboxing_flags,
        .iframe_element_referrer_policy = target_snapshot_params.iframe_element_referrer_policy,
        .opener_policy = move(coop),
        .navigation_timing_type = m_population_request.navigation_timing_type,
        .about_base_url = entry.document_state.about_base_url,
        .user_involvement = m_population_request.user_involvement,
        .agent_cluster_id = {},
        .agent_cluster_is_origin_keyed = false,
        .agent_cluster_cross_origin_isolation_mode = Web::HTML::CrossOriginIsolationMode::None,
        .new_browsing_context_group_id = {},
        .permissions_policy = {},
    };
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#create-navigation-params-by-fetching
void NavigationParamsCreation::fetch_the_next_response()
{
    // 21. While true:
    // 1. If request's reserved client is not null and currentURL's origin is not the same as request's reserved
    //    client's creation URL's origin, then:
    if (auto const& reserved_client = m_request->reserved_client_snapshot(); reserved_client && !m_current_url.origin().is_same_origin(reserved_client->environment.creation_url.origin())) {
        // 1. Run the environment discarding steps for request's reserved client.
        // 2. Set request's reserved client to null.
        m_request->set_reserved_client_snapshot(nullptr);
        m_reserved_client_id.clear();

        // 3. Set commitEarlyHints to null.
        // FIXME: Set commitEarlyHints to null, once processEarlyHintsResponse sets it.
    }

    // 2. If request's reserved client is null, then:
    if (!m_request->reserved_client_snapshot()) {
        auto reserved_client = create_a_navigation_reserved_client(m_navigable, m_current_url);
        m_request->set_reserved_client_snapshot(move(reserved_client.context));
        m_reserved_client_id = reserved_client.id;
    }

    // 3. If the result of should navigation request of type be blocked by Content Security Policy? given request and
    //    cspNavigationType is "Blocked", then set response to a network error and break.
    if (should_the_request_be_blocked_by_content_security_policy()) {
        m_response = Web::Fetch::Infrastructure::Response::network_error("Blocked by Content Security Policy"_string);
        finish();
        return;
    }

    // 4. Set response to null.
    m_response = nullptr;

    // 5. If fetchController is null, then set fetchController to the result of fetching request, with
    //    processEarlyHintsResponse set to processEarlyHintsResponse as defined below, processResponse set to
    //    processResponse as defined below, and useParallelQueue set to true.
    if (!m_fetch) {
        // FIXME: Let processEarlyHintsResponse be the following algorithm given a response earlyResponse:
        //        1. If commitEarlyHints is null, then set commitEarlyHints to the result of processing early hint
        //           headers given earlyResponse and request's reserved client.

        // Let processResponse be the following algorithm given a response fetchedResponse:
        auto weak_this = make_weak_ptr();
        m_fetch = NavigationFetch::start(m_session, *m_request, m_network_loader,
            {
                .process_response = [weak_this](auto fetched_response, auto body) {
                    if (auto self = weak_this.strong_ref())
                        self->process_response(move(fetched_response), move(body)); },
                .on_violation = [weak_this](auto violation) {
                    if (auto self = weak_this.strong_ref())
                        self->report_violation_of_request(violation); },
                .on_transport_activity = [weak_this](auto const& activity) {
                    if (auto self = weak_this.strong_ref(); self && !self->m_cancelled)
                        self->report_transport_activity(activity); },
            });
    }
    // 6. Otherwise, process the next manual redirect for fetchController.
    else {
        m_fetch->process_the_next_manual_redirect();
    }

    // 7. Wait until either response is non-null, or navigable's ongoing navigation changes to no longer equal
    //    navigationId. If the latter condition occurs, then abort fetchController, and return.
    // NB: The owner of the navigation cancels this when its ongoing navigation changes.
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#create-navigation-params-by-fetching
void NavigationParamsCreation::continue_after_response()
{
    NonnullRefPtr response = *m_response;

    // 21.7. Otherwise, proceed onward.

    // AD-HOC: Main fetch can upgrade request's current URL to a potentially trustworthy URL without a redirect.
    //         Treat that like a redirect, so currentURL and entry's URL name the URL that was actually fetched,
    //         which is also response's URL and the document's URL.
    if (m_request->current_url() != m_current_url) {
        m_current_url = m_request->current_url();
        m_result.redirected_url = m_current_url;

        // NB: As steps 1 and 2 do for a redirect, a reserved client of another origin than currentURL's is replaced,
        //     so the response's policies are obtained for the environment its document is created in.
        if (auto const& reserved_client = m_request->reserved_client_snapshot(); reserved_client && !m_current_url.origin().is_same_origin(reserved_client->environment.creation_url.origin())) {
            auto new_reserved_client = create_a_navigation_reserved_client(m_navigable, m_current_url);
            m_request->set_reserved_client_snapshot(move(new_reserved_client.context));
            m_reserved_client_id = new_reserved_client.id;
        }
    }

    // 8. If request's body is null, then set entry's document state's resource to null.
    if (m_request->body().has<Empty>())
        m_result.resource_cleared = true;

    // 9. Set responsePolicyContainer to the result of creating a policy container from a fetch response given response
    //    and request's reserved client.
    auto const& reserved_client = m_request->reserved_client_snapshot();
    auto reserved_client_is_a_non_secure_context = reserved_client->is_secure_context == Web::Fetch::Infrastructure::ReservedClientContext::IsSecureContext::No;
    m_response_policy_container = create_a_policy_container_from_a_fetch_response(*response, reserved_client_is_a_non_secure_context);

    // 10. Set finalSandboxFlags to the union of targetSnapshotParams's sandboxing flags and responsePolicyContainer's
    //     CSP list's CSP-derived sandboxing flags.
    auto const& target_sandboxing_flags = m_population_request.target_snapshot_params.sandboxing_flags;
    m_final_sandbox_flags = target_sandboxing_flags | m_response_policy_container->csp_list.csp_derived_sandboxing_flags();

    // 11. Set responseOrigin to the result of determining the origin given response's URL, finalSandboxFlags, and
    //     entry's document state's initiator origin.
    m_response_origin = Web::HTML::determine_the_origin(response->url(), m_final_sandbox_flags, m_population_request.history_entry.document_state.initiator_origin);

    // 12. If navigable is a top-level traversable:
    // AD-HOC: Skip a network error, which may have no URL to enforce an opener policy with. This algorithm returns
    //         null for it, so the enforcement result would go unused.
    if (!response->is_network_error() && m_navigable.is_top_level_traversable()) {
        // 1. Set responseCOOP to the result of obtaining an opener policy given response and request's reserved client.
        m_response_coop = Web::HTML::obtain_an_opener_policy(*response->header_list(), reserved_client_is_a_non_secure_context);

        // 2. Set coopEnforcementResult to the result of enforcing the response's opener policy given navigable's
        //    active browsing context, response's URL, responseOrigin, responseCOOP, coopEnforcementResult, and
        //    request's referrer.
        m_coop_enforcement_result = Web::HTML::enforce_a_responses_opener_policy(m_navigable.active_document().is_initial_about_blank(), response->url().value(), *m_response_origin, m_response_coop, *m_coop_enforcement_result);

        // 3. If finalSandboxFlags is not empty and responseCOOP's value is not "unsafe-none", then set response to an
        //    appropriate network error and break.
        // NOTE: This results in a network error as one cannot simultaneously provide a clean slate to a response
        //       using opener policy and sandbox the result of navigating to that response.
        // AD-HOC: The spec checks finalSandboxFlags, which include the sandboxing flags of the response's own CSP.
        //         But a response that sandboxes itself isn't one the navigation sandboxed, and its opener policy
        //         still gives it a clean slate, so check only the sandboxing flags the navigation brings. A page
        //         served with both a CSP sandbox and an opener policy then loads rather than failing.
        // https://github.com/web-platform-tests/wpt/blob/master/html/cross-origin-opener-policy/coop-navigate-same-origin-csp-sandbox.html
        if (target_sandboxing_flags != Web::HTML::SandboxingFlagSet {} && m_response_coop.value != Web::HTML::OpenerPolicyValue::UnsafeNone) {
            // AD-HOC: Stop the fetch, as nothing will consume the response this replaces.
            m_fetch->cancel();
            m_response = Web::Fetch::Infrastructure::Response::network_error("Opener policy on a sandboxed navigation response"_string);
            finish();
            return;
        }
    }

    // 13. If all of the following are true:
    //     - response is not a network error;
    //     - navigable is a child navigable;
    //     - response's URL's scheme is an HTTP(S) scheme; and
    //     - the result of performing a cross-origin resource policy check with navigable's container document's
    //       origin, navigable's container document's relevant settings object, request's destination, response, and
    //       true is blocked,
    //     then set response to a network error and break.
    // NB: The container document is the parent navigable's active document.
    if (auto const* parent = m_navigable.parent(); parent && !response->is_network_error() && Web::Fetch::Infrastructure::is_http_or_https_scheme(response->url()->scheme())) {
        auto const& container_document = parent->active_document();
        if (Web::Fetch::Fetching::cross_origin_resource_policy_check(container_document.origin(), container_document.embedder_policy(), *response, Web::Fetch::Fetching::ForNavigation::Yes) == Web::Fetch::Infrastructure::RequestOrResponseBlocking::Blocked) {
            // AD-HOC: Stop the fetch, as nothing will consume the response this replaces.
            m_fetch->cancel();
            m_response = Web::Fetch::Infrastructure::Response::network_error("Blocked by Cross-Origin-Resource-Policy"_string);
            finish();
            return;
        }
    }

    // 14. Set locationURL to response's location URL given currentURL's fragment.
    m_location_url = response->location_url(m_current_url.fragment());

    // 15. If locationURL is failure or null, then break.
    if (m_location_url.is_error() || !m_location_url.value().has_value()) {
        finish();
        return;
    }

    // 16. Assert: locationURL is a URL.
    auto location_url = m_location_url.value().value();

    // NB: A fragment that the redirect names itself replaces the entry's fragment directive, which a fragment
    //     inherited from currentURL keeps.
    if (auto own_location_url = response->location_url({}); !own_location_url.is_error() && own_location_url.value().has_value() && own_location_url.value()->fragment().has_value())
        m_result.redirect_replaced_fragment = true;

    // 17. Set entry's classic history API state to StructuredSerializeForStorage(null).
    m_result.classic_history_api_state = Web::HTML::storage_serialization_record_for_null();

    // 18. Let oldDocState be entry's document state.
    auto const& old_document_state = m_population_request.history_entry.document_state;

    // 19. Set entry's document state to a new document state, with
    //     history policy container: a clone of the oldDocState's history policy container if it is non-null; null
    //                               otherwise
    //     request referrer: oldDocState's request referrer
    //     request referrer policy: oldDocState's request referrer policy
    //     initiator origin: oldDocState's initiator origin
    //     origin: oldDocState's origin
    //     about base URL: oldDocState's about base URL
    //     resource: oldDocState's resource
    //     ever populated: oldDocState's ever populated
    //     was created via cross-origin redirects: oldDocState's was created via cross-origin redirects
    //     navigable target name: oldDocState's navigable target name
    // FIXME: A document state has no "was created via cross-origin redirects" to carry.
    // NB: The user agent initiated flag is kept across the redirect, so a traversal back to the entry still sends
    //     Sec-Fetch-Site:none for a URL the user agent supplied.
    m_result.replacement_document_state = Web::HTML::SessionHistoryDocumentStateDescriptor {
        .id = Application::the().allocate_ui_process_cross_process_id(),
        .history_policy_container = old_document_state.history_policy_container,
        .request_referrer = old_document_state.request_referrer,
        .request_referrer_policy = old_document_state.request_referrer_policy,
        .initiator_origin = old_document_state.initiator_origin,
        .origin = old_document_state.origin,
        .about_base_url = old_document_state.about_base_url,
        .resource = m_result.resource_cleared ? Web::HTML::DocumentResource {} : old_document_state.resource,
        .navigation_same_site_status = old_document_state.navigation_same_site_status,
        .reload_pending = false,
        .reload_bypasses_cache = false,
        .ever_populated = old_document_state.ever_populated,
        .user_agent_initiated = old_document_state.user_agent_initiated,
        .navigable_target_name = old_document_state.navigable_target_name,
        .nested_histories = {},
    };

    // 20. If locationURL's scheme is not an HTTP(S) scheme, then:
    if (!Web::Fetch::Infrastructure::is_http_or_https_scheme(location_url.scheme())) {
        // 1. Set entry's document state's resource to null.
        m_result.replacement_document_state->resource = {};

        // 2. Break.
        finish();
        return;
    }

    // 21. Set currentURL to locationURL.
    m_current_url = location_url;

    // 22. Set entry's URL to currentURL.
    m_result.redirected_url = m_current_url;

    fetch_the_next_response();
}

// DevTools shows the RequestServer requests of the navigation in the navigable's tab, of those that start while it
// inspects the tab.
void NavigationParamsCreation::report_transport_activity(Web::Fetch::Engine::Event::TransportActivity const& activity)
{
    auto view = m_navigable.top_level_traversable().view();
    if (!view.has_value())
        return;
    if (activity.activity.has<Web::Fetch::Engine::Event::TransportActivity::RequestStarted>() && view->has_devtools_client())
        m_devtools_request_ids.set(activity.transport_id, view->allocate_ui_process_network_request_id());
    if (auto request_id = m_devtools_request_ids.get(activity.transport_id); request_id.has_value())
        view->did_receive_network_activity(*request_id, activity);
}

void NavigationParamsCreation::report_violation_of_request(Web::ContentSecurityPolicy::RequestViolation const& violation)
{
    // NB: A request violates only the directives main fetch checks it against, which for a navigation are the
    //     frame-src and object-src of a child navigable's container document.
    auto const* container_document = violation.reported_to.get_pointer<Web::ContentSecurityPolicy::RequestViolation::ContainerDocument>();
    if (!container_document || !m_other_process_steps.report_container_document_violation)
        return;
    Optional<Web::ContentSecurityPolicy::RemoteViolationDirective> directive;
    if (violation.effective_directive == "frame-src"sv)
        directive = Web::ContentSecurityPolicy::RemoteViolationDirective::FrameSrc;
    else if (violation.effective_directive == "object-src"sv)
        directive = Web::ContentSecurityPolicy::RemoteViolationDirective::ObjectSrc;
    if (directive.has_value())
        m_other_process_steps.report_container_document_violation(*directive, container_document->policy_index, violation.resource);
}

// https://w3c.github.io/webappsec-csp/#should-block-navigation-request
bool NavigationParamsCreation::should_the_request_be_blocked_by_content_security_policy()
{
    // 1. Let result be "Allowed".
    auto blocked = false;

    // 2. For each policy of navigation request's policy container's CSP list:
    auto const& policy_container = m_request->policy_container().get<NonnullRefPtr<Web::HTML::PolicyContainer const>>();
    for (auto const& policy : policy_container->csp_list.policies()) {
        // 1. For each directive of policy:
        for (auto const& directive : policy->directives()) {
            // 1. If directive's pre-navigation check returns "Allowed" when executed upon navigation request, type, and
            //    policy skip to the next directive.
            // NB: Of the directives with a pre-navigation check, require-trusted-types-for checks only javascript:
            //     URLs, which are not fetched.
            if (directive.kind() != Web::ContentSecurityPolicy::Directives::Directive::Kind::FormAction
                || Web::ContentSecurityPolicy::Directives::form_action_pre_navigation_check(directive, *m_request, m_population_request.csp_navigation_type, *policy) == Web::ContentSecurityPolicy::Directives::Directive::Result::Allowed) {
                continue;
            }

            // 2. Otherwise, let violation be the result of executing § 2.4.1 Create a violation object for global,
            //    policy, and directive on navigation request's client's global object, policy, and directive's name.
            // 3. Set violation's resource to navigation request's URL.
            // 4. Execute § 5.5 Report a violation on violation.
            // NB: The process hosting the client creates and reports the violation.
            if (m_other_process_steps.report_source_violation)
                m_other_process_steps.report_source_violation(Web::ContentSecurityPolicy::RemoteViolationDirective::FormAction, Web::ContentSecurityPolicy::index_of_policy_in_requests_csp_list(*m_request, *policy), m_request->url());

            // 5. If policy's disposition is "enforce", then set result to "Blocked".
            if (policy->disposition() == Web::ContentSecurityPolicy::Policy::Disposition::Enforce)
                blocked = true;
        }
    }

    // 3. If result is "Allowed", and if navigation request's current URL's scheme is javascript:
    // NB: A javascript: URL is not fetched, and a request is never redirected to one.

    // 4. Return result.
    return blocked;
}

// https://html.spec.whatwg.org/multipage/browsers.html#creating-a-policy-container-from-a-fetch-response
NonnullRefPtr<Web::HTML::PolicyContainer> NavigationParamsCreation::create_a_policy_container_from_a_fetch_response(Web::Fetch::Infrastructure::Response const& response, bool environment_is_a_non_secure_context) const
{
    RefPtr<Web::HTML::PolicyContainer const> blob_url_entry_environment_policy_container;
    if (auto const& entry = m_fetch->blob_url_entry(); entry.has_value())
        blob_url_entry_environment_policy_container = Web::HTML::create_a_policy_container_from_serialized_policy_container(entry->environment_policy_container);
    return Web::HTML::create_a_policy_container_from_a_fetch_response(response, blob_url_entry_environment_policy_container, environment_is_a_non_secure_context);
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#create-navigation-params-by-fetching
void NavigationParamsCreation::process_response(NonnullRefPtr<Web::Fetch::Infrastructure::Response const> const& response, Web::Fetch::Engine::LocalBodyPresentation body)
{
    if (m_cancelled)
        return;
    VERIFY(!m_response);

    // 21.5. processResponse:
    // 1. Set response to fetchedResponse.
    m_response = response;
    m_response_body = move(body);

    // NB: The response satisfies the wait in step 21.7.
    continue_after_response();
}

static Web::HTML::NavigationRequestDescriptor create_navigation_request_descriptor(Web::Fetch::Infrastructure::Request const& request)
{
    return {
        .url_list = request.url_list(),
        .method = request.method(),
        .client_is_null = !request.client().has_value(),
        .referrer = request.referrer(),
        .referrer_policy = request.referrer_policy(),
        .policy_container = request.policy_container().get<NonnullRefPtr<Web::HTML::PolicyContainer const>>()->serialize(),
        .redirect_count = request.redirect_count(),
        .text_directive_user_activation = request.text_directive_user_activation(),
        .browsing_context_group_has_multiple_contexts = request.browsing_context_group_has_multiple_contexts(),
        .cache_mode = request.cache_mode(),
    };
}

static void hold_body(Web::HTML::NavigationResponseDescriptor& descriptor, ByteBuffer body, Web::Fetch::Infrastructure::Response const& response)
{
    descriptor.body = move(body);
    descriptor.encoded_body_size = response.body_info().encoded_size;
    descriptor.decoded_body_size = response.body_info().decoded_size;
}

static Web::HTML::NavigationResponseDescriptor create_navigation_response_descriptor(Web::Fetch::Infrastructure::Response const& response, JsonValue webdriver_bidi_network_response, HashMap<Web::Fetch::Engine::TransportId, u64> const& devtools_request_ids)
{
    Vector<HTTP::Header> headers;
    headers.ensure_capacity(response.header_list()->headers().size());
    for (auto const& header : *response.header_list())
        headers.unchecked_append(header);

    Web::HTML::NavigationResponseBody body;
    if (auto const& network_transport = response.network_transport(); network_transport.has_value()) {
        if (auto const& lease = network_transport->handle->transfer_lease(); lease.has_value()) {
            body = Web::HTML::NavigationResponseBodyHandle {
                .request_server_client_id = lease->source_client_id,
                .request_server_request_id = lease->source_request_id,
                .request_server_top_level_site = {},
                .devtools_request_id = devtools_request_ids.get(network_transport->handle->id()).copy(),
            };
        }
    }

    return {
        .url_list = response.url_list(),
        .status = response.status(),
        .status_message = response.status_message(),
        .headers = move(headers),
        .timing_allow_passed = response.timing_allow_passed(),
        .cache_state = response.cache_state(),
        .navigation_timing_allow_values_list = response.navigation_timing_allow_values_list(),
        .redirect_taint = response.redirect_taint(),
        .body = move(body),
        .encoded_body_size = 0,
        .decoded_body_size = 0,
        .webdriver_bidi_network_response = move(webdriver_bidi_network_response),
    };
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#create-navigation-params-by-fetching
void NavigationParamsCreation::finish()
{
    // AD-HOC: Tell the fetch whether a manual redirect it handed over is the navigation's response, which is the case
    //         when neither step 22 nor step 23 returns.
    if (m_fetch) {
        if (!m_response->is_network_error() && !m_location_url.is_error() && !m_location_url.value().has_value())
            m_fetch->accept_redirect_as_final();
        else
            m_fetch->abandon_redirect();
    }

    auto const& history_entry = m_population_request.history_entry;
    auto navigation_id = m_population_request.navigation_id.is_empty() ? Optional<Utf16String> {} : Optional<Utf16String> { m_population_request.navigation_id };

    auto complete = [this] {
        auto completion_steps = move(m_completion_steps);
        completion_steps(move(m_result));
    };

    // 22. If locationURL is a URL whose scheme is not a fetch scheme, then return a new non-fetch scheme navigation
    //     params, with
    //     id: navigationId
    //     navigable: navigable
    //     URL: locationURL
    //     target snapshot sandboxing flags: targetSnapshotParams's sandboxing flags
    //     source snapshot has transient activation: sourceSnapshotParams's has transient activation
    //     initiator origin: responseOrigin
    //     navigation timing type: navTimingType
    //     user involvement: userInvolvement
    if (!m_location_url.is_error() && m_location_url.value().has_value() && !Web::Fetch::Infrastructure::is_fetch_scheme(m_location_url.value()->scheme())) {
        m_result.navigation_params = Web::HTML::NonFetchSchemeNavigationParamsDescriptor {
            .id = navigation_id,
            .navigable_id = m_navigable.id(),
            .url = m_location_url.value().value(),
            .target_snapshot_sandboxing_flags = m_population_request.target_snapshot_params.sandboxing_flags,
            .source_snapshot_has_transient_activation = m_population_request.source_snapshot_params.has_transient_activation,
            .initiator_origin = *m_response_origin,
            .navigation_timing_type = m_population_request.navigation_timing_type,
            .user_involvement = m_population_request.user_involvement,
        };
        complete();
        return;
    }

    // 23. If any of the following are true:
    //       - response is a network error;
    //       - locationURL is failure; or
    //       - locationURL is a URL whose scheme is a fetch scheme
    //     then return null.
    if (m_response->is_network_error()) {
        // AD-HOC: We pass the error message if we have one in NullWithError
        m_result.navigation_params = m_response->network_error_message().map([](auto const& error_message) {
            return Utf16String::from_utf8(error_message);
        });
        complete();
        return;
    }
    if (m_location_url.is_error() || m_location_url.value().has_value()) {
        m_result.navigation_params = Web::HTML::NavigationParamsNullOrError {};
        complete();
        return;
    }

    // 24. Assert: locationURL is null and response is not a network error.

    if (Web::Fetch::Infrastructure::is_http_or_https_scheme(m_request->current_url().scheme()))
        m_result.navigation_same_site_status = m_request->same_site_status();

    // 25. Let resultPolicyContainer be the result of determining navigation params policy container given response's
    //     URL, entry's document state's history policy container, sourceSnapshotParams's source policy container,
    //     null, and responsePolicyContainer.
    RefPtr<Web::HTML::PolicyContainer const> history_policy_container;
    if (auto const* serialized = history_entry.document_state.history_policy_container.get_pointer<Web::HTML::SerializedPolicyContainer>())
        history_policy_container = Web::HTML::create_a_policy_container_from_serialized_policy_container(*serialized);
    auto source_policy_container = Web::HTML::create_a_policy_container_from_serialized_policy_container(m_population_request.source_snapshot_params.source_policy_container);
    auto result_policy_container = Web::HTML::determine_navigation_params_policy_container(*m_response->url(), history_policy_container, source_policy_container, {}, m_response_policy_container);

    // 26. If navigable's container is an iframe, and response's timing allow passed flag is set, then set navigable's
    //     container's pending resource-timing start time to null.
    // NB: The container is in the process of the container document.
    auto const& hosted_state = m_navigable.hosted_state();
    if (m_navigable.parent() && hosted_state.has_value() && hosted_state->container.local_name.has_value() && *hosted_state->container.local_name == "iframe"sv && m_response->timing_allow_passed()) {
        if (m_other_process_steps.clear_container_pending_resource_timing_start_time)
            m_other_process_steps.clear_container_pending_resource_timing_start_time(m_population_request.navigation_id);
    }

    // 27. Return a new navigation params, with
    //     id: navigationId
    //     navigable: navigable
    //     request: request
    //     response: response
    //     fetch controller: fetchController
    //     commit early hints: commitEarlyHints
    //     opener policy: responseCOOP
    //     reserved environment: request's reserved client
    //     origin: responseOrigin
    //     policy container: resultPolicyContainer
    //     final sandboxing flag set: finalSandboxFlags
    //     COOP enforcement result: coopEnforcementResult
    //     navigation timing type: navTimingType
    //     about base URL: entry's document state's about base URL
    //     user involvement: userInvolvement
    // FIXME: Value for iframe element referrer policy is missing in the spec. https://github.com/whatwg/html/issues/12567
    //        So, we default to the empty string.
    auto const& reserved_client = *m_request->reserved_client_snapshot();
    m_result.navigation_params = Web::HTML::NavigationParamsDescriptor {
        .id = navigation_id,
        .navigable_id = m_navigable.id(),
        .request = create_navigation_request_descriptor(*m_request),
        .response = create_navigation_response_descriptor(*m_response, m_fetch->webdriver_bidi_network_response(*m_response), m_devtools_request_ids),
        .fetch_timing_info = Web::Fetch::Infrastructure::create_navigation_fetch_timing_info_descriptor(m_fetch->timing_info()),
        .coop_enforcement_result = *m_coop_enforcement_result,
        .reserved_environment = Web::HTML::NavigationEnvironmentDescriptor {
            .id = *m_reserved_client_id,
            .creation_url = reserved_client.environment.creation_url,
            .top_level_creation_url = reserved_client.environment.top_level_creation_url,
            .top_level_origin = reserved_client.environment.top_level_origin,
        },
        .origin = *m_response_origin,
        .policy_container = result_policy_container->serialize(),
        .final_sandboxing_flag_set = m_final_sandbox_flags,
        .iframe_element_referrer_policy = m_population_request.target_snapshot_params.iframe_element_referrer_policy,
        .opener_policy = m_response_coop,
        .navigation_timing_type = m_population_request.navigation_timing_type,
        .about_base_url = m_population_request.history_entry.document_state.about_base_url,
        .user_involvement = m_population_request.user_involvement,
        .agent_cluster_id = {},
        .agent_cluster_is_origin_keyed = false,
        .agent_cluster_cross_origin_isolation_mode = Web::HTML::CrossOriginIsolationMode::None,
        .new_browsing_context_group_id = {},
        .permissions_policy = {},
    };

    // NB: A response with no body in RequestServer holds its body here, which the process creating the document gets
    //     with the navigation params.
    auto& descriptor = m_result.navigation_params.get<Web::HTML::NavigationParamsDescriptor>();
    auto const* delivered_body = m_response_body.get_pointer<Web::Fetch::Engine::Delivered<Web::Fetch::Engine::NonNullLocalBodyHandle>>();
    if (!descriptor.response.body.has<Empty>() || !delivered_body) {
        complete();
        return;
    }
    if (auto const* bytes = delivered_body->handle().get_pointer<Core::ImmutableBytes>()) {
        hold_body(descriptor.response, MUST(ByteBuffer::copy(bytes->bytes())), *m_response);
        complete();
        return;
    }
    auto const& channel = delivered_body->handle().get<NonnullRefPtr<Web::Fetch::Engine::FetchByteChannel>>();
    auto length = m_response->body().has_value() ? m_response->body()->length() : Optional<u64> {};
    Web::Fetch::Engine::read_whole_body(Web::Fetch::Infrastructure::ResponseBody { channel, length }, [weak_this = make_weak_ptr(), complete = move(complete)](Web::Fetch::Engine::WholeBodyReadResult result) mutable {
        auto self = weak_this.strong_ref();
        if (!self || self->m_cancelled)
            return;
        if (auto* bytes = result.get_pointer<ByteBuffer>())
            hold_body(self->m_result.navigation_params.get<Web::HTML::NavigationParamsDescriptor>().response, move(*bytes), *self->m_response);
        else
            self->m_result.navigation_params = Web::HTML::NavigationParamsNullOrError { Utf16String::from_utf8("Unable to read the response body"sv) };
        complete();
    });
}

}
