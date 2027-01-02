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
#include <LibFetch/Fetch/Infrastructure/NetworkPartitionKey.h>
#include <LibFetch/HTML/PolicyContainerFromFetchResponse.h>
#include <LibHTTP/Authentication.h>
#include <LibURL/ExtensionScheme.h>
#include <LibWebCommon/ContentSecurityPolicy/Policy.h>
#include <LibWebCommon/Fetch/Infrastructure/URL.h>
#include <LibWebCommon/HTML/BrowsingContext.h>
#include <LibWebCommon/HTML/CrossOrigin/OpenerPolicyEnforcement.h>
#include <LibWebCommon/HTML/POSTResource.h>
#include <LibWebCommon/HTML/SerializationRecords.h>
#include <LibWebCommon/HTML/URLLength.h>
#include <LibWebView/Application.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/ExtensionIdentity.h>
#include <LibWebView/NavigationParamsCreation.h>
#include <LibWebView/NavigationRequest.h>
#include <LibWebView/PageKeeper.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/ServiceWorkerRegistry.h>
#include <LibWebView/ViewImplementation.h>

namespace WebView {

RefPtr<NavigationParamsCreation> NavigationParamsCreation::start(BrowsingSession& session, CanonicalNavigable& navigable, Web::HTML::NavigationPopulationRequest const& request, OngoingNavigation expected_ongoing_navigation, RefPtr<Web::Fetch::Infrastructure::ClientContextSnapshot const> source_client_context, AllowPOST allow_POST, OtherProcessSteps other_process_steps, NonnullRefPtr<NetworkLoader> network_loader, CompletionSteps completion_steps)
{
    auto creation = adopt_ref(*new NavigationParamsCreation(session, navigable, request, move(expected_ongoing_navigation), allow_POST, move(other_process_steps), move(network_loader), move(completion_steps)));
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

    // A tab that goes back to its saved page fetches nothing.
    if (auto view = m_navigable.top_level_traversable().view(); view.has_value() && m_navigable.is_top_level_traversable()) {
        if (auto saved_page = view->page_keeper().page_of(entry)) {
            create_navigation_params_of_a_saved_page(saved_page.release_nonnull());
            return {};
        }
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
    m_result.navigation_params = Web::HTML::NonFetchSchemeNavigationParams {
        .url = entry.url,
        .initiator_origin = entry.document_state.initiator_origin.value_or_lazy_evaluated([] { return URL::Origin::create_opaque(); }),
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

static NavigationPopulationResult null_navigation_population_result()
{
    return {
        .navigation_params = Web::HTML::NavigationParamsNullOrError {},
    };
}

NavigationParamsCreation::NavigationParamsCreation(BrowsingSession& session, CanonicalNavigable& navigable, Web::HTML::NavigationPopulationRequest const& request, OngoingNavigation expected_ongoing_navigation, AllowPOST allow_POST, OtherProcessSteps other_process_steps, NonnullRefPtr<NetworkLoader> network_loader, CompletionSteps completion_steps)
    : m_session(session)
    , m_navigable(navigable)
    , m_population_request(request)
    , m_expected_ongoing_navigation(move(expected_ongoing_navigation))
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
    cancel_the_prompt_for_credentials();
    m_page_cover_hold = nullptr;
    cancel_fetch();
}

void NavigationParamsCreation::cancel_the_prompt_for_credentials()
{
    if (!exchange(m_is_prompting_for_credentials, false))
        return;
    auto request = exchange(m_authentication_request, {});
    if (auto view = m_navigable.top_level_traversable().view(); view.has_value() && request.has_value())
        view->cancel_authentication_request(*request);
}

void NavigationParamsCreation::cancel_fetch()
{
    if (auto fetch_event = exchange(m_navigation_fetch_event, {}); fetch_event.has_value())
        m_session->service_worker_registry->cancel_hub_fetch_event(*fetch_event);
    if (auto preload = exchange(m_navigation_preload, {}); preload.has_value())
        m_session->service_worker_registry->cancel_navigation_preload(*preload);
    m_service_worker_response_body = nullptr;
    if (m_fetch_controller)
        m_fetch_controller->cancel();
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#create-navigation-params-by-fetching
void NavigationParamsCreation::ongoing_navigation_changed()
{
    // AD-HOC: The wait for the end user to give credentials for the response is part of the wait for the response.
    if (m_cancelled || !m_completion_steps || (m_response && !m_is_prompting_for_credentials))
        return;

    // 21.7. Wait until either response is non-null, or navigable's ongoing navigation changes to no longer equal
    //       navigationId. If the latter condition occurs, then abort fetchController, and return.
    // AD-HOC: Compare with the ongoing navigation the population expects, which is a traversal while one populates.
    if (m_navigable.ongoing_navigation() == m_expected_ongoing_navigation)
        return;
    m_cancelled = true;
    cancel_the_prompt_for_credentials();
    m_page_cover_hold = nullptr;
    cancel_fetch();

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
    auto response = Web::Fetch::Infrastructure::Response::create();
    response->set_url_list({ response_url });
    response->header_list()->append({ "Content-Type"sv, "text/html;charset=utf-8"sv });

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
    if (auto container = m_navigable.container(); container.has_value())
        container_document_policy_container = Web::HTML::create_a_policy_container_from_serialized_policy_container(container->node_document_policy_container());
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
    m_result.navigation_params = NavigationParams {
        .request = {},
        .response = move(response),
        .response_body = MUST(ByteBuffer::copy(document_resource_utf8.bytes())),
        .fetch_timing_info = {},
        .coop_enforcement_result = move(coop_enforcement_result),
        .reserved_environment = {},
        .origin = move(response_origin),
        .policy_container = move(policy_container),
        .final_sandboxing_flag_set = target_snapshot_params.sandboxing_flags,
        .iframe_element_referrer_policy = target_snapshot_params.iframe_element_referrer_policy,
        .opener_policy = move(coop),
        .about_base_url = entry.document_state.about_base_url,
    };
}

// Creates the navigation params that fetching gave the document when it was created, from the response of then.
void NavigationParamsCreation::create_navigation_params_of_a_saved_page(NonnullRefPtr<SavedPage> saved_page)
{
    auto const& creation_url = saved_page->creation_url;
    auto const& entry = m_population_request.history_entry;
    auto const& target_snapshot_params = m_population_request.target_snapshot_params;

    auto response = Web::Fetch::Infrastructure::Response::create();
    response->set_url_list({ creation_url });
    response->set_status(saved_page->response_status);
    for (auto const& header : *saved_page->response_headers) {
        // NB: The page did what these say when it was loaded first.
        if (!header.name.view().is_one_of_ignoring_ascii_case("Link"sv, "Refresh"sv))
            response->header_list()->append(header);
    }

    auto reserved_client = create_a_navigation_reserved_client(m_navigable, creation_url);
    auto is_a_non_secure_context = reserved_client.context->is_secure_context == Web::Fetch::Infrastructure::ReservedClientContext::IsSecureContext::No;
    auto response_policy_container = Web::HTML::create_a_policy_container_from_a_fetch_response(*response, {}, is_a_non_secure_context);
    auto sandboxing_flags = target_snapshot_params.sandboxing_flags | response_policy_container->csp_list.csp_derived_sandboxing_flags();
    auto origin = Web::HTML::determine_the_origin(creation_url, sandboxing_flags, entry.document_state.initiator_origin);
    auto opener_policy = Web::HTML::obtain_an_opener_policy(*response->header_list(), is_a_non_secure_context);

    auto const& active_document = m_navigable.active_document();
    Web::HTML::OpenerPolicyEnforcementResult current_enforcement_result {
        .url = m_navigable.active_document_url(),
        .origin = active_document.origin(),
        .opener_policy = active_document.opener_policy(),
        .current_context_is_navigation_source = false,
    };

    m_result.navigation_params = NavigationParams {
        .request = {},
        .response = move(response),
        .fetch_timing_info = {},
        .coop_enforcement_result = Web::HTML::enforce_a_responses_opener_policy(active_document.is_initial_about_blank(), creation_url, origin, opener_policy, current_enforcement_result),
        .reserved_environment = Web::HTML::NavigationEnvironmentDescriptor {
            .id = reserved_client.id,
            .creation_url = reserved_client.context->environment.creation_url,
            .top_level_creation_url = reserved_client.context->environment.top_level_creation_url,
            .top_level_origin = reserved_client.context->environment.top_level_origin,
            .is_secure_context = !is_a_non_secure_context,
        },
        .reserved_environment_lifetime = reserved_client.lifetime,
        .origin = move(origin),
        .policy_container = Web::HTML::determine_navigation_params_policy_container(creation_url, {}, {}, {}, response_policy_container),
        .final_sandboxing_flag_set = sandboxing_flags,
        .iframe_element_referrer_policy = target_snapshot_params.iframe_element_referrer_policy,
        .opener_policy = move(opener_policy),
        .about_base_url = entry.document_state.about_base_url,
        .saved_page = move(saved_page),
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
        m_reserved_client_lifetime = nullptr;

        // 3. Set commitEarlyHints to null.
        // FIXME: Set commitEarlyHints to null, once processEarlyHintsResponse sets it.
    }

    // 2. If request's reserved client is null, then:
    if (!m_request->reserved_client_snapshot()) {
        auto reserved_client = create_a_navigation_reserved_client(m_navigable, m_current_url);
        m_request->set_reserved_client_snapshot(move(reserved_client.context));
        m_reserved_client_id = reserved_client.id;
        m_reserved_client_lifetime = move(reserved_client.lifetime);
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
    m_service_worker_response_body = nullptr;
    m_service_worker_response_has_a_null_body = false;
    m_service_worker_response_has_no_url = false;

    // 5. If fetchController is null, then set fetchController to the result of fetching request, with
    //    processEarlyHintsResponse set to processEarlyHintsResponse as defined below, processResponse set to
    //    processResponse as defined below, and useParallelQueue set to true.
    if (!m_fetch_controller) {
        // FIXME: Let processEarlyHintsResponse be the following algorithm given a response earlyResponse:
        //        1. If commitEarlyHints is null, then set commitEarlyHints to the result of processing early hint
        //           headers given earlyResponse and request's reserved client.

        // Let processResponse be the following algorithm given a response fetchedResponse:
        auto weak_this = make_weak_ptr();
        m_fetch_controller = WebView::fetch(m_session, *m_request, m_network_loader, FetchController::ResponseBody::LeftInRequestServer, FetchController::ManualRedirects::Processed,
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
                .handle_fetch = [weak_this](auto request, auto on_complete) {
                    if (auto self = weak_this.strong_ref(); self && !self->m_cancelled)
                        self->handle_fetch(move(request), move(on_complete)); },
            });
    }
    // 6. Otherwise, process the next manual redirect for fetchController.
    else {
        m_fetch_controller->process_the_next_manual_redirect();
    }
    if (auto view = m_navigable.top_level_traversable().view(); view.has_value() && m_navigable.is_top_level_traversable())
        view->did_change_which_server_navigation_waits_for({});

    // 7. Wait until either response is non-null, or navigable's ongoing navigation changes to no longer equal
    //    navigationId. If the latter condition occurs, then abort fetchController, and return.
    // NB: The owner of the navigation cancels this when its ongoing navigation changes.
}

// https://w3c.github.io/ServiceWorker/#on-fetch-request-algorithm
void NavigationParamsCreation::handle_fetch(NonnullRefPtr<Web::Fetch::Infrastructure::Request> const& request, Function<void(RefPtr<Web::Fetch::Infrastructure::Response>)> on_complete)
{
    // 1. Let registration be null.
    // 2. Let client be request's client.
    // 3. Let reservedClient be request's reserved client.
    auto const& reserved_client = request->reserved_client_snapshot();

    // 4. Let preloadResponse be a new promise.
    // NB: The worker's process creates it.
    // 5. Let workerRealm be null.
    // FIXME: 6. Let timingInfo be a new service worker timing info.

    // 7. Assert: request's destination is not "serviceworker".
    // 8. If request's destination is either "embed" or "object", then:
    //    1. Return null.
    // 9. Else if request is a non-subresource request, then:
    //    1. If reservedClient is not null and is an environment settings object, then:
    //       1. If reservedClient is not a secure context, return null.
    //    2. Else:
    //       1. If request's url is not a potentially trustworthy URL, return null.
    //    3. If request is a navigation request and the navigation triggering it was initiated with a shift+reload or
    //       equivalent, return null.
    //    4. Assert reservedClient is not null.
    // NB: The fetch engine offers no request that these steps return null for.
    VERIFY(request->is_navigation_request());
    VERIFY(reserved_client);

    // AD-HOC: A navigation whose document gets an opaque origin from its sandboxing flags is not matched to a service
    //         worker registration. The steps match the request's URL whatever the document's origin will be.
    //         https://github.com/w3c/ServiceWorker/issues/1390
    if (has_flag(m_population_request.target_snapshot_params.sandboxing_flags, Web::HTML::SandboxingFlagSet::SandboxedOrigin)) {
        on_complete(nullptr);
        return;
    }

    // NB: The session's service worker registry runs the steps that follow.
    m_service_worker_response_body = nullptr;
    auto weak_this = make_weak_ptr();
    m_navigation_fetch_event = m_session->service_worker_registry->handle_fetch_of_navigation(*reserved_client, *request, m_network_loader->navigation_frame(), [weak_this, on_complete = move(on_complete)](Web::ServiceWorker::FetchEventResult result) {
        auto self = weak_this.strong_ref();
        if (!self || self->m_cancelled)
            return;
        self->m_navigation_fetch_event = {};
        on_complete(self->response_from_fetch_event_result(move(result)));
    });

    // NB: The preload of a navigation is that of the request's current URL, which a redirect leaves behind. A preload
    //     outlives its fetch event.
    if (auto preload = exchange(m_navigation_preload, m_navigation_fetch_event); preload.has_value())
        m_session->service_worker_registry->cancel_navigation_preload(*preload);
}

RefPtr<Web::Fetch::Infrastructure::Response> NavigationParamsCreation::response_from_fetch_event_result(Web::ServiceWorker::FetchEventResult result)
{
    auto const* response_with_body = result.get_pointer<Web::ServiceWorker::FetchEventResponseWithBody>();

    // https://fetch.spec.whatwg.org/#concept-http-fetch
    // 3.5.7. If one of the following is true
    //        [...]
    //        - request's redirect mode is not "follow" and response's URL list has more than one item
    //        then return a network error.
    // NB: A navigation request's redirect mode is "manual". The steps below can empty the URL list, so the check of this
    //     condition is made here.
    if (response_with_body && response_with_body->response.url_list.size() > 1)
        return Web::Fetch::Infrastructure::Response::network_error("The service worker responded with a redirected response"_string);

    auto response = WebView::response_from_fetch_event_result(result, m_request->current_url().origin(), m_session->blob_url_store.ptr());
    if (response_with_body) {
        m_service_worker_response_has_no_url = response_with_body->response.url_list.is_empty();
        m_service_worker_response_has_a_null_body = !response_with_body->body.has_value();
        if (response_with_body->body.has_value() && !response->is_network_error()) {
            auto body = ServiceWorkerNavigationBody::create(*response_with_body->body);
            if (body.is_error()) {
                dbgln("Unable to take up the channel of a service worker's response body: {}", body.error());
                return Web::Fetch::Infrastructure::Response::network_error("The body of the service worker's response could not be read"_string);
            }
            m_service_worker_response_body = body.release_value();
        }
    }
    return response;
}

void NavigationParamsCreation::set_entry_url(URL::URL const& url, bool replaces_fragment)
{
    auto& entry = m_population_request.history_entry;
    auto& updates = m_result.history_entry_updates;
    entry.url = url;
    auto directive = Web::HTML::remove_the_fragment_directive(entry.url);
    if (replaces_fragment || directive.has_value()) {
        entry.directive_state_value = move(directive);
        updates.replace_fragment_directive = true;
        updates.fragment_directive = entry.directive_state_value;
    }
    updates.url = entry.url;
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
        set_entry_url(m_current_url, false);

        // NB: As steps 1 and 2 do for a redirect, a reserved client of another origin than currentURL's is replaced,
        //     so the response's policies are obtained for the environment its document is created in.
        if (auto const& reserved_client = m_request->reserved_client_snapshot(); reserved_client && !m_current_url.origin().is_same_origin(reserved_client->environment.creation_url.origin())) {
            auto new_reserved_client = create_a_navigation_reserved_client(m_navigable, m_current_url);
            m_request->set_reserved_client_snapshot(move(new_reserved_client.context));
            m_reserved_client_id = new_reserved_client.id;
            m_reserved_client_lifetime = move(new_reserved_client.lifetime);
        }
    }

    // 8. If request's body is null, then set entry's document state's resource to null.
    auto& entry = m_population_request.history_entry;
    if (m_request->body().has<Empty>()) {
        entry.document_state.resource = Empty {};
        m_result.history_entry_updates.clear_resource = true;
    }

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
            m_fetch_controller->cancel();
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
    if (auto const* container_document = m_navigable.container_document(); container_document && !response->is_network_error() && Web::Fetch::Infrastructure::is_http_or_https_scheme(response->url()->scheme())) {
        if (Web::Fetch::Fetching::cross_origin_resource_policy_check(container_document->origin(), container_document->embedder_policy(), *response, Web::Fetch::Fetching::ForNavigation::Yes) == Web::Fetch::Infrastructure::RequestOrResponseBlocking::Blocked) {
            // AD-HOC: Stop the fetch, as nothing will consume the response this replaces.
            m_fetch_controller->cancel();
            m_response = Web::Fetch::Infrastructure::Response::network_error("Blocked by Cross-Origin-Resource-Policy"_string);
            finish();
            return;
        }
    }

    // 14. Set locationURL to response's location URL given currentURL's fragment.
    // AD-HOC: A service worker can respond to the navigation with an opaque-redirect filtered response, whose own
    //         status is 0. The redirect to follow is that of its internal response.
    auto redirect_response = response->type() == Web::Fetch::Infrastructure::Response::Type::OpaqueRedirect ? response->unsafe_response() : response;
    m_location_url = redirect_response->location_url(m_current_url.fragment());

    // AD-HOC: A URL that's too long counts as failure.
    if (!m_location_url.is_error() && m_location_url.value().has_value() && Web::HTML::is_url_too_long_to_navigate_to(*m_location_url.value()))
        m_location_url = Error::from_string_literal("URL is too long");

    // 15. If locationURL is failure or null, then break.
    if (m_location_url.is_error() || !m_location_url.value().has_value()) {
        finish();
        return;
    }

    // 16. Assert: locationURL is a URL.
    auto location_url = m_location_url.value().value();
    if (ExtensionIdentity::intercept_navigation(m_navigable, location_url)) {
        cancel();
        auto completion_steps = move(m_completion_steps);
        completion_steps(null_navigation_population_result());
        return;
    }

    // NB: A fragment that the redirect names itself replaces the entry's fragment directive, which a fragment
    //     inherited from currentURL keeps.
    auto own_location_url = redirect_response->location_url({});
    bool replaces_fragment = redirect_response->redirected_by_extension()
        || (!own_location_url.is_error() && own_location_url.value().has_value() && own_location_url.value()->fragment().has_value());

    // 17. Set entry's classic history API state to StructuredSerializeForStorage(null).
    entry.classic_history_api_state = Web::HTML::storage_serialization_record_for_null();
    m_result.history_entry_updates.clear_classic_history_api_state = true;

    // 18. Let oldDocState be entry's document state.
    auto old_document_state = move(entry.document_state);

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
    entry.document_state = {
        .id = Application::the().allocate_ui_process_cross_process_id(),
        .history_policy_container = old_document_state.history_policy_container,
        .request_referrer = old_document_state.request_referrer,
        .request_referrer_policy = old_document_state.request_referrer_policy,
        .initiator_origin = old_document_state.initiator_origin,
        .origin = old_document_state.origin,
        .about_base_url = old_document_state.about_base_url,
        .resource = move(old_document_state.resource),
        .navigation_same_site_status = old_document_state.navigation_same_site_status,
        .reload_pending = false,
        .reload_bypasses_cache = false,
        .ever_populated = old_document_state.ever_populated,
        .user_agent_initiated = old_document_state.user_agent_initiated,
        .navigable_target_name = old_document_state.navigable_target_name,
        .nested_histories = {},
    };

    // 20. If locationURL's scheme is not an HTTP(S) scheme, then:
    // INTEROP: A redirect to a file of an extension is followed as one to an HTTP(S) URL is. The Hub serves the file
    //          only if web_accessible_resources gives it to the origin of the URL that redirected.
    if (!Web::Fetch::Infrastructure::is_http_or_https_scheme(location_url.scheme()) && !URL::is_extension_scheme(location_url.scheme())) {
        // 1. Set entry's document state's resource to null.
        entry.document_state.resource = {};
        m_result.history_entry_updates.replacement_document_state = entry.document_state;

        // 2. Break.
        finish();
        return;
    }

    m_result.history_entry_updates.replacement_document_state = entry.document_state;

    // 21. Set currentURL to locationURL.
    m_current_url = location_url;

    // 22. Set entry's URL to currentURL.
    set_entry_url(m_current_url, replaces_fragment);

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
    auto request_id = activity.activity.has<Web::Fetch::Engine::Event::TransportActivity::RequestFinished>()
        ? m_devtools_request_ids.take(activity.transport_id)
        : m_devtools_request_ids.get(activity.transport_id).copy();
    if (request_id.has_value())
        view->did_receive_network_activity(*request_id, activity);
}

void NavigationParamsCreation::report_violation_of_request(Web::ContentSecurityPolicy::RequestViolation const& violation)
{
    // NB: A request violates only the directives main fetch checks it against, which for a navigation are the
    //     frame-src and object-src of a child navigable's container document.
    auto const* container_document = violation.reported_to.get_pointer<Web::ContentSecurityPolicy::RequestViolation::ContainerDocument>();
    if (!container_document || !m_other_process_steps.report_container_document_violation)
        return;
    if (auto directive = Web::ContentSecurityPolicy::remote_violation_directive_from_name(violation.effective_directive); directive.has_value())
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
    if (auto const& entry = m_fetch_controller->blob_url_entry(); entry.has_value())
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

    if (prompt_for_credentials())
        return;

    // NB: The response satisfies the wait in step 21.7.
    continue_after_response();
}

// https://fetch.spec.whatwg.org/#concept-http-network-or-cache-fetch
// AD-HOC: Fetch prompts the end user while it fetches. The fetch that a service worker makes for a navigation has no
//         traversable to prompt in, so navigating prompts instead, once it has the response.
bool NavigationParamsCreation::prompt_for_credentials()
{
    if (m_response->status() != 401)
        return false;
    auto challenge = HTTP::find_a_challenge_for_credentials(m_response->header_list());
    if (!challenge.has_value())
        return false;

    // 15.2.1. If request's body's source is null, then return a network error.
    // AD-HOC: The navigation gets the response instead.
    if (auto const* body = m_request->body().get_pointer<Web::Fetch::Infrastructure::FetchBody>(); body && !body->source().has_value())
        return false;

    if (m_request->authentication().has<Web::Fetch::Infrastructure::Request::ChallengeHandled>())
        return false;

    // NB: A response that a service worker made up is no challenge of the server at the URL.
    if (m_service_worker_response_has_no_url)
        return false;
    if (auto response_url = m_response->url(); !response_url.has_value() || !response_url->equals(m_request->current_url(), URL::ExcludeFragment::Yes))
        return false;

    // NB: A fetch of a service worker that did not include credentials would not send stored ones either.
    if (!m_response->request_includes_credentials())
        return false;

    // NB: A request without a network partition key sends no stored credentials.
    if (!Web::Fetch::Infrastructure::determine_the_network_partition_key(*m_request).has_value())
        return false;

    auto realm = challenge->realm.value_or({});

    // NB: Credentials that the server rejected are gone by now. The fetch did not send those that are still stored for
    //     the realm, so it would not send others either.
    if (auto entry = m_session->authentication_store.entry_for_realm(top_level_site_of_authentication_entries(), m_request->current_url(), realm); entry.has_value()) {
        // NB: No server accepted the credentials that the end user gave for this navigation.
        if (entry == m_authentication_entry_of_the_prompt)
            m_session->authentication_store.remove_rejected_entry(top_level_site_of_authentication_entries(), m_request->current_url(), realm, *entry);
        return false;
    }

    auto view = m_navigable.top_level_traversable().view();
    if (!view.has_value())
        return false;

    auto navigates_top_level_traversable = m_navigable.is_top_level_traversable()
        ? ViewImplementation::NavigatesTopLevelTraversable::Yes
        : ViewImplementation::NavigatesTopLevelTraversable::No;
    m_is_prompting_for_credentials = true;
    auto request = view->request_authentication(m_request->current_url(), navigates_top_level_traversable, [weak_this = make_weak_ptr(), realm = move(realm)](auto result) {
        auto self = weak_this.strong_ref();
        if (!self || self->m_cancelled)
            return;
        self->m_is_prompting_for_credentials = false;
        self->m_authentication_request.clear();
        if (auto view = self->m_navigable.top_level_traversable().view(); view.has_value() && self->m_navigable.is_top_level_traversable())
            self->m_page_cover_hold = view->page_cover_hold();
        result.visit(
            [&](Empty) { self->continue_after_response(); },
            [&](AuthenticationStore::Credentials& credentials) { self->fetch_with_credentials(realm, move(credentials)); },
            [&](ViewImplementation::CredentialsOfAnotherRequest) {
                // The credentials may be for another realm. Those for this realm cover the URL from here on.
                auto& store = self->m_session->authentication_store;
                auto site = self->top_level_site_of_authentication_entries();
                if (auto entry = store.entry_for_realm(site, self->m_request->current_url(), realm); entry.has_value() && store.authorization_for_entry(site, self->m_request->current_url(), *entry).has_value())
                    self->fetch_again_with_authentication_entry(*entry);
                else if (!self->prompt_for_credentials())
                    self->continue_after_response();
            });
    });
    if (!request.has_value()) {
        m_is_prompting_for_credentials = false;
        return false;
    }
    // NB: The steps may have run already.
    if (m_is_prompting_for_credentials)
        m_authentication_request = request;
    return true;
}

Utf16String NavigationParamsCreation::top_level_site_of_authentication_entries() const
{
    auto network_isolation_key = Web::Fetch::Infrastructure::determine_the_network_partition_key(*m_request);
    return network_isolation_key.map([](auto const& key) { return key.top_level_site; }).value_or({});
}

void NavigationParamsCreation::fetch_with_credentials(ByteString const& realm, AuthenticationStore::Credentials credentials)
{
    m_authentication_entry_of_the_prompt = m_session->authentication_store.set_credentials(top_level_site_of_authentication_entries(), m_request->current_url(), realm, move(credentials));
    fetch_again_with_authentication_entry(*m_authentication_entry_of_the_prompt);
}

void NavigationParamsCreation::fetch_again_with_authentication_entry(AuthenticationStore::EntryId entry)
{
    if (m_fetch_controller)
        m_fetch_controller->hand_over_requester();
    cancel_fetch();
    m_fetch_controller = nullptr;
    m_response_body = Web::Fetch::Engine::NullBody {};

    // 15.2.2. Set request's body to the body of the result of safely extracting request's body's source.
    if (auto const* body = m_request->body().get_pointer<Web::Fetch::Infrastructure::FetchBody>()) {
        auto source = body->source();
        m_request->set_body(Web::Fetch::Infrastructure::FetchBody::from_bytes(*source));
    }

    m_request->set_authentication(Web::Fetch::Infrastructure::Request::AuthenticationEntryForURL { m_request->current_url().serialize(URL::ExcludeFragment::Yes), entry });
    fetch_the_next_response();
}

static Web::HTML::NavigationResponseBody navigation_response_body(Web::Fetch::Infrastructure::Response const& response, HashMap<Web::Fetch::Engine::TransportId, u64> const& devtools_request_ids)
{
    if (auto const& network_transport = response.network_transport(); network_transport.has_value()) {
        if (auto const& lease = network_transport->handle->transfer_lease(); lease.has_value()) {
            return Web::HTML::NavigationResponseBodyHandle {
                .request_server_client_id = lease->source_client_id,
                .request_server_request_id = lease->source_request_id,
                .request_server_top_level_site = {},
                .devtools_request_id = devtools_request_ids.get(network_transport->handle->id()).copy(),
            };
        }
    }

    return {};
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#create-navigation-params-by-fetching
void NavigationParamsCreation::finish()
{
    // AD-HOC: Tell the fetch whether a manual redirect it handed over is the navigation's response, which is the case
    //         when neither step 22 nor step 23 returns.
    if (m_fetch_controller) {
        if (!m_response->is_network_error() && !m_location_url.is_error() && !m_location_url.value().has_value())
            m_fetch_controller->accept_redirect_as_final();
        else
            m_fetch_controller->abandon_redirect();

        // NB: The blob URL may have been revoked by the time the Hub places the document.
        m_result.blob_url_creator = m_fetch_controller->blob_url_creator();
    }

    auto const& history_entry = m_population_request.history_entry;

    auto complete = [this] {
        if (m_result.navigation_params.has<Web::HTML::NavigationParamsNullOrError>() && m_result.history_entry_updates.url.has_value())
            m_result.failed_url = m_current_url;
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
        m_result.navigation_params = Web::HTML::NonFetchSchemeNavigationParams {
            .url = *m_location_url.value(),
            .initiator_origin = *m_response_origin,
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
        m_result.was_canceled_by_embedder = m_network_loader->canceled_a_load();
        complete();
        return;
    }
    if (m_location_url.is_error() || m_location_url.value().has_value()) {
        m_result.navigation_params = Web::HTML::NavigationParamsNullOrError {};
        complete();
        return;
    }

    // 24. Assert: locationURL is null and response is not a network error.

    if (Web::Fetch::Infrastructure::is_http_or_https_scheme(m_request->current_url().scheme())) {
        m_population_request.history_entry.document_state.navigation_same_site_status = m_request->same_site_status();
        m_result.history_entry_updates.navigation_same_site_status = m_request->same_site_status();
    }

    // 25. Let resultPolicyContainer be the result of determining navigation params policy container given response's
    //     URL, entry's document state's history policy container, sourceSnapshotParams's source policy container,
    //     null, and responsePolicyContainer.
    RefPtr<Web::HTML::PolicyContainer const> history_policy_container;
    if (auto const* serialized = history_entry.document_state.history_policy_container.get_pointer<Web::HTML::SerializedPolicyContainer>())
        history_policy_container = Web::HTML::create_a_policy_container_from_serialized_policy_container(*serialized);
    auto source_policy_container = Web::HTML::create_a_policy_container_from_serialized_policy_container(m_population_request.source_snapshot_params.source_policy_container);
    auto result_policy_container = Web::HTML::determine_navigation_params_policy_container(*m_response->url(), history_policy_container, source_policy_container, {}, m_response_policy_container);

    // AD-HOC: HTML takes the embedder policy from the response, but extension files have no COEP header. Inherit the
    //         parent's policy so it also applies to what the extension frame embeds.
    if (auto const* container_document = m_navigable.container_document(); container_document && URL::is_extension_scheme(m_response->url()->scheme()))
        result_policy_container->embedder_policy = container_document->embedder_policy();

    // 26. If navigable's container is an iframe, and response's timing allow passed flag is set, then set navigable's
    //     container's pending resource-timing start time to null.
    // NB: The container is in the process of the container document.
    auto container = m_navigable.container();
    if (container.has_value() && container->element.local_name.has_value() && *container->element.local_name == "iframe"sv && m_response->timing_allow_passed()) {
        if (m_other_process_steps.clear_container_pending_resource_timing_start_time && m_population_request.navigation_id.has_value())
            m_other_process_steps.clear_container_pending_resource_timing_start_time(*m_population_request.navigation_id);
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
    m_result.navigation_params = NavigationParams {
        .request = m_request,
        .response = NonnullRefPtr { *m_response },
        .response_body = navigation_response_body(*m_response, m_devtools_request_ids),
        .webdriver_bidi_network_response = m_fetch_controller->webdriver_bidi_network_response(*m_response),
        .fetch_timing_info = m_fetch_controller->timing_info(),
        .coop_enforcement_result = *m_coop_enforcement_result,
        .reserved_environment = Web::HTML::NavigationEnvironmentDescriptor {
            .id = *m_reserved_client_id,
            .creation_url = reserved_client.environment.creation_url,
            .top_level_creation_url = reserved_client.environment.top_level_creation_url,
            .top_level_origin = reserved_client.environment.top_level_origin,
            .is_secure_context = reserved_client.is_secure_context == Web::Fetch::Infrastructure::ReservedClientContext::IsSecureContext::Yes,
        },
        .reserved_environment_lifetime = m_reserved_client_lifetime,
        .service_worker_response_body = m_service_worker_response_body,
        .origin = *m_response_origin,
        .policy_container = move(result_policy_container),
        .final_sandboxing_flag_set = m_final_sandbox_flags,
        .iframe_element_referrer_policy = m_population_request.target_snapshot_params.iframe_element_referrer_policy,
        .opener_policy = m_response_coop,
        .about_base_url = m_population_request.history_entry.document_state.about_base_url,
    };

    // NB: A response with no body in RequestServer holds its body here, which the process creating the document gets
    //     with the navigation params.
    auto& descriptor = m_result.navigation_params.get<NavigationParams>();
    // AD-HOC: A response that a service worker gave the navigation's fetch event can have a null body, which loading a
    //         document does not expect.
    if (m_service_worker_response_has_a_null_body)
        descriptor.response_body = ByteBuffer {};

    auto const* delivered_body = m_response_body.get_pointer<Web::Fetch::Engine::Delivered<Web::Fetch::Engine::NonNullLocalBodyHandle>>();
    if (!descriptor.response_body.has<Empty>() || !delivered_body || descriptor.service_worker_response_body) {
        complete();
        return;
    }
    if (auto const* bytes = delivered_body->handle().get_pointer<Core::ImmutableBytes>()) {
        descriptor.response_body = MUST(ByteBuffer::copy(bytes->bytes()));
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
            self->m_result.navigation_params.get<NavigationParams>().response_body = move(*bytes);
        else
            self->m_result.navigation_params = Web::HTML::NavigationParamsNullOrError { Utf16String::from_utf8("Unable to read the response body"sv) };
        complete();
    });
}

}
