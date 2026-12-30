/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/RequestServerManager.h>

#include <AK/AnyOf.h>
#include <AK/Random.h>
#include <LibCore/EventLoop.h>
#include <LibCore/StatsLog.h>
#include <LibFetch/Fetch/Fetching/Checks.h>
#include <LibHTTP/HeaderList.h>
#include <LibURL/ExtensionScheme.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/Fetch/Infrastructure/URL.h>
#include <LibWebCommon/HTML/BrowsingContext.h>
#include <LibWebCommon/HTML/HistoryOperation.h>
#include <LibWebCommon/HTML/SerializationRecords.h>
#include <LibWebCommon/HTML/URLLength.h>
#include <LibWebCommon/Page/ViewportIsFullscreen.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalBrowsingContextGroup.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/DisplayCaptureManager.h>
#include <LibWebView/ExtensionActions.h>
#include <LibWebView/ExtensionBackgroundPage.h>
#include <LibWebView/ExtensionContentScripts.h>
#include <LibWebView/ExtensionIdentity.h>
#include <LibWebView/ExtensionPorts.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionWebNavigation.h>
#include <LibWebView/ExtensionWebRequests.h>
#include <LibWebView/PictureInPictureManager.h>
#include <LibWebView/ServiceWorkerRegistry.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebDriverBiDi.h>

namespace WebView {

NavigationFrame CanonicalNavigable::navigation_frame() const
{
    return { extension_frame_id(), m_parent ? static_cast<i64>(m_parent->extension_frame_id()) : -1 };
}

CanonicalNavigableContainer CanonicalNavigableContainer::create(NonnullRefPtr<CanonicalDocument> node_document, Web::HTML::ReplicatedContainerState reported_state)
{
    return {
        .node_document = move(node_document),
        .element = move(reported_state.element),
        .reported_node_document_policy_container = move(reported_state.document.policy_container),
        .node_document_cache_mode_while_loading = reported_state.document.cache_mode_while_loading,
    };
}

Web::HTML::SerializedPolicyContainer CanonicalNavigableContainer::node_document_policy_container() const
{
    auto policy_container = reported_node_document_policy_container;
    policy_container.embedder_policy = node_document->embedder_policy();
    return policy_container;
}

Web::HTML::ReplicatedContainerState CanonicalNavigableContainer::replicated_state() const
{
    return {
        .element = element,
        .document = {
            .active_sandboxing_flag_set = node_document->active_sandboxing_flag_set(),
            .policy_container = node_document_policy_container(),
            .permissions_policy = node_document->permissions_policy(),
            .cache_mode_while_loading = node_document_cache_mode_while_loading,
        },
    };
}

CanonicalNavigable::CanonicalNavigable(Web::HTML::CrossProcessId id, Optional<CanonicalNavigableContainer> container)
    : m_id(id)
    , m_container(move(container))
{
    static u64 s_next_extension_frame_id = 1;
    m_extension_frame_id = s_next_extension_frame_id++;
}

RefPtr<WebContentPage> CanonicalNavigable::reporting_page() const
{
    if (!m_container.has_value())
        return {};
    return m_container->node_document->host();
}

void CanonicalNavigable::set_active_session_history_entry(RefPtr<CanonicalSessionHistoryEntry> entry)
{
    m_active_session_history_entry = move(entry);
    if (m_active_session_history_entry && m_active_session_history_entry->document_state->document)
        m_active_session_history_entry->document_state->document->set_navigable({}, this);
}

CanonicalDocument& CanonicalNavigable::active_document() const
{
    // A navigable's active document is its active session history entry's document.
    VERIFY(m_active_session_history_entry && m_active_session_history_entry->document_state->document);
    return *m_active_session_history_entry->document_state->document;
}

URL::URL const& CanonicalNavigable::active_document_url() const
{
    VERIFY(m_active_session_history_entry);
    return m_active_session_history_entry->url;
}

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#fallback-base-url
URL::URL CanonicalNavigable::fallback_base_url_of_active_document(URL::URL const& document_url) const
{
    // 1. If document's URL matches about:blank or matches about:srcdoc, and document's about base URL is non-null,
    //    then return document's about base URL.
    auto const& about_base_url = active_session_history_entry()->document_state->about_base_url;
    if ((Web::HTML::url_matches_about_blank(document_url) || Web::HTML::url_matches_about_srcdoc(document_url)) && about_base_url.has_value())
        return *about_base_url;

    // 2. Return document's URL.
    return document_url;
}

CanonicalBrowsingContext& CanonicalNavigable::active_browsing_context() const
{
    // A navigable's active browsing context is its active document's browsing context.
    return active_document().browsing_context();
}

static u64 s_next_focus_order { 1 };

void CanonicalNavigable::did_gain_focus()
{
    auto focus_order = s_next_focus_order++;
    for (auto* navigable = this; navigable; navigable = navigable->parent())
        navigable->m_last_focus_order = focus_order;
}

static Utf16String generate_a_random_uuid()
{
    auto uuid = generate_random_uuid();
    return Utf16String::from_ascii_without_validation(uuid.bytes());
}

RefPtr<WebContentPage> CanonicalNavigation::worker() const
{
    return state.visit(
        [&](WaitingForWorker const&) -> RefPtr<WebContentPage> { return nullptr; },
        [&](Populating const& populating) -> RefPtr<WebContentPage> { return populating.loader->page_to_populate() ? nullptr : page; },
        [&](auto const& state) -> RefPtr<WebContentPage> { return state.runs_in == RunsIn::Worker ? page : nullptr; });
}

RefPtr<WebContentPage> CanonicalNavigation::host() const
{
    return state.visit(
        [&](WaitingForWorker const&) -> RefPtr<WebContentPage> { return nullptr; },
        [&](Populating const& populating) { return populating.loader->page_to_populate(); },
        [&](auto const& state) -> RefPtr<WebContentPage> { return state.runs_in == RunsIn::Host ? page : nullptr; });
}

RefPtr<NavigationLoader> CanonicalNavigation::loader() const
{
    return state.visit([](auto const& state) -> RefPtr<NavigationLoader> {
        if constexpr (requires { state.loader; })
            return state.loader;
        else
            return nullptr;
    });
}

URL::URL const& CanonicalNavigation::current_url() const
{
    if (auto loader = this->loader())
        return loader->request().history_entry.url;
    return url;
}

// A navigation made again from the same source — one the user stopped, or a crash cut short — as a GET: A retry
// shouldn't resubmit a form behind the user's back, so the document resource isn't sent again.
Web::HTML::PreparedNavigationDescriptor prepare_navigation_to_retry(Web::HTML::PreparedNavigationDescriptor navigation)
{
    navigation.document_resource = {};
    navigation.navigation_api_state = {};
    navigation.csp_navigation_type = Web::ContentSecurityPolicy::Directives::NavigationType::Other;
    navigation.navigation_id = generate_a_random_uuid();
    return navigation;
}

static Web::HTML::PreparedNavigationDescriptor prepare_navigation_to_retry(URL::URL const& url, Web::HTML::NavigationStartRequest const& request)
{
    auto history_handling = request.history_handling == Web::HTML::HistoryHandlingBehavior::Push
        ? Web::Bindings::NavigationHistoryBehavior::Push
        : Web::Bindings::NavigationHistoryBehavior::Replace;
    return prepare_navigation_to_retry({
        .url = url,
        .document_resource = {},
        .history_handling = history_handling,
        .navigation_api_state = {},
        .referrer_policy = request.request_referrer_policy,
        .user_involvement = request.user_involvement,
        .navigation_id = {},
        .initial_insertion = Web::HTML::InitialInsertion::No,
        .csp_navigation_type = request.csp_navigation_type,
        .source_snapshot_params = request.source_snapshot_params,
        .initiator_origin_snapshot = request.initiator_origin,
        .initiator_base_url_snapshot = request.initiator_base_url.value_or(URL::about_blank()),
    });
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#the-navigation-must-be-a-replace
static bool navigation_must_be_a_replace(URL::URL const& url, CanonicalDocument const& document)
{
    return url.scheme() == "javascript"sv || document.is_initial_about_blank();
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate
// NB: This navigation has no sourceDocument.
void CanonicalNavigable::navigate(URL::URL url, Web::HTML::DocumentResource document_resource, Web::Bindings::NavigationHistoryBehavior history_handling)
{
    begin_navigation(prepare_navigation(move(url), move(document_resource), history_handling), WebContentPage::UserAgent {});
}

// Steps 1 to 7 of navigate, for a navigation from the browser's UI.
Web::HTML::PreparedNavigationDescriptor CanonicalNavigable::prepare_navigation(URL::URL url, Web::HTML::DocumentResource document_resource, Web::Bindings::NavigationHistoryBehavior history_handling)
{
    auto user_involvement = Web::HTML::UserNavigationInvolvement::BrowserUI;

    // 1. Let cspNavigationType be "form-submission" if formDataEntryList is non-null; otherwise "other".
    auto csp_navigation_type = Web::ContentSecurityPolicy::Directives::NavigationType::Other;

    // 2. Let sourceSnapshotParams be the result of snapshotting source snapshot params given sourceDocument.
    auto source_snapshot_params = Web::HTML::create_navigation_source_snapshot_without_a_source_document();

    // 3. Let initiatorOriginSnapshot be a new opaque origin.
    auto initiator_origin_snapshot = URL::Origin::create_opaque();

    // 4. Let initiatorBaseURLSnapshot be about:blank.
    auto initiator_base_url_snapshot = URL::about_blank();

    // 5. If sourceDocument is null:
    //    1. Assert: userInvolvement is "browser UI".
    //    2. If url's scheme is "javascript", then set initiatorOriginSnapshot to navigable's active document's origin.
    if (url.scheme() == "javascript"sv)
        initiator_origin_snapshot = active_document().origin();

    // 7. Let navigationId be the result of generating a random UUID.
    auto navigation_id = generate_a_random_uuid();

    // 9. If the surrounding agent is equal to navigable's active document's relevant agent, then continue these steps.
    //    Otherwise, queue a global task on the navigation and traversal task source given navigable's active window to
    //    continue these steps.
    // NB: The remaining steps run here, but for those that need navigable's active document, which run in the process
    //     hosting it.
    return {
        .url = move(url),
        .document_resource = move(document_resource),
        .history_handling = history_handling,
        .navigation_api_state = {},
        .referrer_policy = Web::ReferrerPolicy::ReferrerPolicy::EmptyString,
        .user_involvement = user_involvement,
        .navigation_id = move(navigation_id),
        .initial_insertion = Web::HTML::InitialInsertion::No,
        .csp_navigation_type = csp_navigation_type,
        .source_snapshot_params = move(source_snapshot_params),
        .initiator_origin_snapshot = move(initiator_origin_snapshot),
        .initiator_base_url_snapshot = move(initiator_base_url_snapshot),
    };
}

// AD-HOC: The browser shows the popup of a WebExtension as the extension's, so the popup only shows pages of the extension.
//         Its navigations to other pages fail, and the popup stays where it was. Frames in the popup may go anywhere.
bool CanonicalNavigable::is_navigation_refused_by_extension_popup(URL::URL const& url) const
{
    if (!is_top_level_traversable())
        return false;
    auto view = top_level_traversable().view();
    if (!view.has_value())
        return false;
    if (view->extension_sidebar_window().has_value())
        return !Application::the().extension_sidebar_may_show(view->view_id(), url);
    return view->is_extension_popup() && !Application::the().extension_popup_may_show(view->view_id(), url);
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate
void CanonicalNavigable::begin_navigation(Web::HTML::PreparedNavigationDescriptor navigation, WebContentPage::NavigationInitiator initiator)
{
    auto& traversable = top_level_traversable();
    auto const& url = navigation.url;
    auto user_involvement = navigation.user_involvement;
    auto const& navigation_id = navigation.navigation_id;

    // AD-HOC: See is_url_too_long_to_navigate_to().
    if (!WebContentPage::may_navigate_to(initiator, url)
        || Web::HTML::is_url_too_long_to_navigate_to(url)
        || ExtensionIdentity::intercept_navigation(*this, url)
        || is_navigation_refused_by_extension_popup(url)) {
        if (auto* webdriver_bidi = WebDriverBiDi::the())
            webdriver_bidi->navigation_failed(*this, { .id = navigation_id, .status = WebDriverBiDi::NavigationStatusType::Canceled, .url = url });
        return;
    }

    // AD-HOC: While the navigable is handed to another page, continue against the document activated next.
    if (m_handoff.has_value()) {
        auto blob_url = BlobURLHandle::for_url(blob_url_store(), url);
        m_handoff->waiting_navigations.append({ move(navigation), move(initiator), move(blob_url) });
        return;
    }

    // 10. If navigable's active document's unload counter is greater than 0, then invoke WebDriver BiDi navigation failed
    //     with navigable and a WebDriver BiDi navigation status whose id is navigationId, status is "canceled", and url
    //     is url, and return.
    if (active_document().unload_counter() > 0) {
        if (auto* webdriver_bidi = WebDriverBiDi::the())
            webdriver_bidi->navigation_failed(*this, { .id = navigation_id, .status = WebDriverBiDi::NavigationStatusType::Canceled, .url = url });
        return;
    }

    if (is_top_level_traversable() && user_involvement == Web::HTML::UserNavigationInvolvement::BrowserUI)
        traversable.end_earlier_traversals();

    // NB: The page hosting navigable's active document, which has its container if any process does, runs steps 11,
    //     12, and 17.

    // FIXME: 13. If navigable's allowed to perform a navigation or history update returns blocked, then invoke
    //            WebDriver BiDi navigation failed with navigable and a WebDriver BiDi navigation status whose
    //            id is navigationId, status is "canceled", and url is url, and return.

    // 14. If historyHandling is "auto":
    auto history_handling = navigation.history_handling;
    if (history_handling == Web::Bindings::NavigationHistoryBehavior::Auto) {
        // 1. If url equals navigable's active document's URL, and either userInvolvement is "browser UI" or
        //    initiatorOriginSnapshot is same origin with navigable's active document's origin, then set historyHandling
        //    to "replace".
        // INTEROP: Other engines push a form submission that sends a body, so that each submission has an entry.
        if (url == active_document_url()
            && !navigation.document_resource.has<Web::HTML::POSTResource>()
            && (user_involvement == Web::HTML::UserNavigationInvolvement::BrowserUI || navigation.initiator_origin_snapshot.is_same_origin(active_document().origin()))) {
            history_handling = Web::Bindings::NavigationHistoryBehavior::Replace;
        }

        // 2. Otherwise, set historyHandling to "push".
        else {
            history_handling = Web::Bindings::NavigationHistoryBehavior::Push;
        }
    }

    // 15. If the navigation must be a replace given url and navigable's active document, then set historyHandling to
    //     "replace".
    if (navigation_must_be_a_replace(url, active_document()))
        history_handling = Web::Bindings::NavigationHistoryBehavior::Replace;

    // 16. If all of the following are true:
    //     - documentResource is null;
    //     - response is null;
    //     - url equals navigable's active session history entry's URL with exclude fragments set to true; and
    //     - url's fragment is non-null,
    //     then:
    // NB: A lost document is not there to navigate to a fragment of: it is loaded again instead.
    auto host = active_document().host();
    if (host
        && navigation.document_resource.has<Empty>()
        && url.equals(active_session_history_entry()->url, URL::ExcludeFragment::Yes)
        && url.fragment().has_value()) {
        // 1. Navigate to a fragment given navigable, url, historyHandling, userInvolvement, sourceElement,
        //    navigationAPIState, and navigationId.
        host->async_navigate_to_a_fragment(id(), url, to_history_handling_behavior(history_handling), user_involvement, navigation_id);

        // 2. Return.
        return;
    }

    // 18. Let targetSnapshotParams be the result of snapshotting target snapshot params given navigable.
    auto target_snapshot_params = snapshot_target_snapshot_params();

    // 19. Invoke WebDriver BiDi navigation started with navigable and a new WebDriver BiDi navigation status whose id is
    //     navigationId, status is "pending", and url is url.
    if (auto* webdriver_bidi = WebDriverBiDi::the())
        webdriver_bidi->navigation_started(*this, { .id = navigation_id, .status = WebDriverBiDi::NavigationStatusType::Pending, .url = url });

    // 20. If navigable's ongoing navigation is "traversal":
    // AD-HOC: A navigation from the browser's UI goes on, and takes the navigable over from the traversal.
    if (m_ongoing_navigation.has<OngoingTraversal>() && user_involvement != Web::HTML::UserNavigationInvolvement::BrowserUI) {
        // 1. Invoke WebDriver BiDi navigation failed with navigable and a new WebDriver BiDi navigation status whose id
        //    is navigationId, status is "canceled", and url is url.
        if (auto* webdriver_bidi = WebDriverBiDi::the())
            webdriver_bidi->navigation_failed(*this, { .id = navigation_id, .status = WebDriverBiDi::NavigationStatusType::Canceled, .url = url });

        // 2. Return.
        return;
    }

    // NB: The process hosting navigable's active document evaluates a javascript: URL at step 22. A lost document is
    //     not there to evaluate it against, and the navigation does nothing.
    auto is_javascript_url = url.scheme() == "javascript"sv;
    if (is_javascript_url && !host) {
        if (auto* webdriver_bidi = WebDriverBiDi::the())
            webdriver_bidi->navigation_failed(*this, { .id = navigation_id, .status = WebDriverBiDi::NavigationStatusType::Canceled, .url = url });
        return;
    }

    // 21. Set the ongoing navigation for navigable to navigationId.
    // NB: It is set with the navigation's steps: evaluating a javascript: URL from step 22, or those step 25 runs.

    // 22. If url's scheme is "javascript":
    if (is_javascript_url) {
        auto target = begin_evaluating_javascript_url(url, navigation_id, *host, target_snapshot_params);

        // 1. Let request be a new request, with
        //    URL: url
        //    client: sourceSnapshotParams's fetch client
        //    policy container: sourceSnapshotParams's source policy container
        // 2. Queue a global task on the navigation and traversal task source given navigable's active window to navigate
        //    to a javascript: URL given navigable, request, historyHandling, initiatorOriginSnapshot, userInvolvement,
        //    cspNavigationType, initialInsertion, and navigationId.
        host->async_navigate_to_a_javascript_url(id(), target, url, to_history_handling_behavior(history_handling), navigation.initiator_origin_snapshot, navigation.source_snapshot_params, user_involvement, navigation.csp_navigation_type, navigation_id);

        // 3. Return.
        return;
    }

    // NB: Step 23 fires the navigate event at navigable's active window, which is gone with a lost document. It is not
    //     fired for a navigation from the browser's UI, nor for a sourceDocument in another agent, which is never same
    //     origin-domain with navigable's active document.

    // FIXME: 24. If sourceDocument is navigable's container document, then reserve deferred fetch quota for navigable's
    //            container given url's origin.

    // 25. In parallel, run these steps:
    // NB: The page hosting navigable's active document, or standing in for it, runs the unload check and population's
    //     first steps.
    auto worker = traversable.page_hosting(*this);
    if (!worker || !worker->is_open()) {
        clear_ongoing_navigation();
        if (auto* webdriver_bidi = WebDriverBiDi::the())
            webdriver_bidi->navigation_failed(*this, { .id = navigation_id, .status = WebDriverBiDi::NavigationStatusType::Canceled, .url = url });
        return;
    }
    auto start_request = Web::HTML::NavigationStartRequest {
        .document_resource = move(navigation.document_resource),
        .request_referrer_policy = navigation.referrer_policy,
        .initiator_origin = navigation.initiator_origin_snapshot,
        .initiator_base_url = navigation.initiator_base_url_snapshot,
        .source_snapshot_params = move(navigation.source_snapshot_params),
        .target_snapshot_params = target_snapshot_params,
        .csp_navigation_type = navigation.csp_navigation_type,
        .history_handling = to_history_handling_behavior(history_handling),
        .user_involvement = user_involvement,
    };
    worker->async_set_ongoing_navigation(id(), navigation_id);
    admit_navigation(move(navigation.url), move(navigation.navigation_id), move(start_request), move(initiator), *worker);
}

void CanonicalNavigable::admit_navigation(URL::URL url, Utf16String navigation_id, Web::HTML::NavigationStartRequest start_request, WebContentPage::NavigationInitiator initiator, WebContentPage& worker)
{
    NavigationToRetry retry { prepare_navigation_to_retry(url, start_request), move(initiator) };

    // AD-HOC: Step 25 waits while a navigation being finalized is to activate a document in another page, so that it
    //         runs in the page hosting the navigable once that is settled.
    auto waits_for_worker = has_document_to_activate_in_another_page();
    auto state = waits_for_worker
        ? CanonicalNavigation::State { CanonicalNavigation::WaitingForWorker { move(start_request), worker } }
        : CanonicalNavigation::State { CanonicalNavigation::CheckingIfUnloadingIsCanceled { move(start_request) } };
    set_ongoing_navigation({
        .url = move(url),
        .navigation_id = navigation_id,
        .retry = move(retry),
        .sequence_number = top_level_traversable().next_sequence_number(),
        .state = move(state),
        .page = waits_for_worker ? nullptr : &worker,
    });
    if (!waits_for_worker)
        worker.begin_navigation_unload_check(*this, navigation_id);
}

bool CanonicalNavigable::has_document_to_activate_in_another_page() const
{
    return any_of(m_navigations, [&](auto const& navigation) {
        if (!navigation->is_finalizing() || !navigation->history_entry)
            return false;
        auto const& document = navigation->history_entry->document_state->populated_document;
        return document && document->host() && document->host() != active_document().host();
    });
}

void CanonicalNavigable::continue_navigation_waiting_for_worker()
{
    auto navigation = uncommitted_navigation();
    if (!navigation || !navigation->state.has<CanonicalNavigation::WaitingForWorker>() || has_document_to_activate_in_another_page())
        return;

    auto worker = top_level_traversable().page_hosting(*this);
    if (!worker || !worker->is_open()) {
        cancel_uncommitted_navigation(*navigation);
        return;
    }
    auto& waiting = navigation->state.get<CanonicalNavigation::WaitingForWorker>();
    if (worker != waiting.holding_page) {
        if (waiting.holding_page->is_open())
            waiting.holding_page->async_navigation_ended(id(), navigation->navigation_id);
        worker->async_adopt_held_navigation(id(), navigation->navigation_id);
        // NB: Another document became active in the meantime, so the unload check runs here for that one.
        waiting.start_request.checked_if_unloading_is_canceled = false;
    }

    navigation->state = CanonicalNavigation::CheckingIfUnloadingIsCanceled { move(waiting.start_request) };
    navigation->page = worker;
    worker->begin_navigation_unload_check(*this, navigation->navigation_id);
}

// https://html.spec.whatwg.org/multipage/browsers.html#obtain-browsing-context-navigation
// NB: The browsing context is returned with its active document, which nothing else holds for a new one.
CanonicalBrowsingContext::BrowsingContextAndDocument CanonicalNavigable::obtain_a_browsing_context_to_use_for_a_navigation_response(NavigationParams const& navigation_params)
{
    // 1. Let browsingContext be navigationParams's navigable's active browsing context.
    CanonicalBrowsingContext::BrowsingContextAndDocument browsing_context { active_browsing_context(), active_document() };

    // 2. If browsingContext is not a top-level browsing context, then return browsingContext.
    if (!is_top_level_traversable())
        return browsing_context;

    // 3. Let coopEnforcementResult be navigationParams's COOP enforcement result.
    auto const& coop_enforcement_result = navigation_params.coop_enforcement_result;

    // 4. Let swapGroup be coopEnforcementResult's needs a browsing context group switch.
    auto swap_group = coop_enforcement_result.needs_a_browsing_context_group_switch;

    // NB: Steps 5-8 only affect swapGroup through optional choices. This implementation does not take them.

    // 9. If swapGroup is false, then:
    if (!swap_group) {
        // FIXME: 1. If coopEnforcementResult's would need a browsing context group switch due to report-only is true,
        //           set browsingContext's virtual browsing context group ID to a new unique identifier.

        // 2. Return browsingContext.
        return browsing_context;
    }

    // 10. Let newBrowsingContext be the first return value of creating a new top-level browsing context and document.
    // NB: The navigation response's document replaces that document before any process creates it.
    auto new_browsing_context = CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({});

    // 11. Let navigationCOOP be navigationParams's cross-origin opener policy.
    auto const& navigation_coop = navigation_params.opener_policy;

    // 12. If navigationCOOP's value is "same-origin-plus-COEP", then set newBrowsingContext's group's cross-origin
    //     isolation mode to either "logical" or "concrete". The choice of which is implementation-defined.
    if (navigation_coop.value == Web::HTML::OpenerPolicyValue::SameOriginPlusCOEP)
        new_browsing_context.browsing_context->group()->set_cross_origin_isolation_mode(Web::HTML::CrossOriginIsolationMode::Concrete);

    // 13. Let sandboxFlags be a clone of navigationParams's final sandboxing flag set.
    // AD-HOC: Leave out the flags of the response's own CSP, which apply to its document only.
    auto sandbox_flags = browsing_context.browsing_context->popup_sandboxing_flag_set();

    // 14. If sandboxFlags is not empty, then:
    if (sandbox_flags != Web::HTML::SandboxingFlagSet {}) {
        // 1. Assert: navigationCOOP's value is "unsafe-none".
        VERIFY(navigation_coop.value == Web::HTML::OpenerPolicyValue::UnsafeNone);

        // 2. Assert: newBrowsingContext's popup sandboxing flag set is empty.
        VERIFY(new_browsing_context.browsing_context->popup_sandboxing_flag_set() == Web::HTML::SandboxingFlagSet {});

        // 3. Set newBrowsingContext's popup sandboxing flag set to sandboxFlags.
        new_browsing_context.browsing_context->set_popup_sandboxing_flag_set(sandbox_flags);
    }

    // 15. Return newBrowsingContext.
    return new_browsing_context;
}

// https://html.spec.whatwg.org/multipage/document-lifecycle.html#initialise-the-document-object
CanonicalNavigable::InitializedDocument CanonicalNavigable::create_and_initialize_a_document(NavigationParams const& navigation_params, Web::HTML::CrossProcessId document_id, ReuseInitialWindow reuse_initial_window, Optional<Web::HTML::EnvironmentId> existing_environment_id)
{
    // 1. Let browsingContext be the result of obtaining a browsing context to use for a navigation response given navigationParams.
    auto browsing_context_and_document = obtain_a_browsing_context_to_use_for_a_navigation_response(navigation_params);
    auto& browsing_context = browsing_context_and_document.browsing_context;

    // 2. Let permissionsPolicy be the result of creating a permissions policy from a response given navigationParams's
    //    navigable's container, navigationParams's origin, and navigationParams's response.
    auto header_list = navigation_params.response->header_list();
    auto permissions_policy = create_a_permissions_policy_from_a_response(navigation_params.origin, *header_list);

    // 3. Let creationURL be navigationParams's response's URL.
    auto creation_url = navigation_params.response->url();

    // 4. If navigationParams's request is non-null, then set creationURL to navigationParams's request's current URL.
    if (navigation_params.request)
        creation_url = navigation_params.request->current_url();
    VERIFY(creation_url.has_value());

    // 5. Let window be null.
    RefPtr<CanonicalWindow> window;
    Optional<Variant<Web::HTML::ReusedWindow, Web::HTML::NewWindow>> window_initialization;

    // 6. If browsingContext's active document's is initial about:blank is true, and browsingContext's active document's
    //    origin is same origin-domain with navigationParams's origin, then set window to browsingContext's active window.
    // AD-HOC: The window must still exist in the process that will create the document.
    auto active_document = browsing_context->active_document();
    if (reuse_initial_window == ReuseInitialWindow::Yes && active_document->is_initial_about_blank()
        && active_document->origin().is_same_origin_domain(navigation_params.origin)) {
        window = browsing_context->active_window();
        window_initialization = Web::HTML::ReusedWindow { .document_id = active_document->id() };
    }
    // 7. Otherwise:
    else {
        // 1. Let oacHeader be the result of getting a structured field value given `Origin-Agent-Cluster` and "item"
        //    from navigationParams's response's header list.
        auto oac_header = header_list->get_structured_field_value<HTTP::StructuredFields::Item>("Origin-Agent-Cluster"sv);

        // 2. Let requestsOAC be true if oacHeader is not null and oacHeader[0] is the boolean true; otherwise false.
        auto requests_oac = oac_header.has_value() && oac_header->bare_item.has<bool>() && oac_header->bare_item.get<bool>();

        // 3. If navigationParams's reserved environment is a non-secure context, then set requestsOAC to false.
        if (navigation_params.reserved_environment.has_value() && !navigation_params.reserved_environment->is_secure_context)
            requests_oac = false;

        // 4. Let agent be the result of obtaining a similar-origin window agent given navigationParams's origin,
        //    browsingContext's group, and requestsOAC.
        auto agent = browsing_context->top_level_browsing_context().group()->obtain_similar_origin_window_agent(navigation_params.origin, requests_oac);

        // 5. Let realmExecutionContext be the result of creating a new realm given agent and the following customizations:
        //    - For the global object, create a new Window object.
        //    - For the global this binding, use browsingContext's WindowProxy object.
        // 6. Set window to the global object of realmExecutionContext's Realm component.
        // NB: The realm is in the process hosting agent. The Hub holds the canonical Window.
        window = CanonicalWindow::create(agent);

        // 7. Let topLevelCreationURL be creationURL.
        auto top_level_creation_url = *creation_url;

        // 8. Let topLevelOrigin be navigationParams's origin.
        auto top_level_origin = navigation_params.origin;

        // 9. If navigable's container is not null, then:
        if (auto const* container = container_document()) {
            // 1. Let parentEnvironment be navigable's container's relevant settings object.
            auto const& parent_environment = container->relevant_global_object().relevant_settings_object();

            // 2. Set topLevelCreationURL to parentEnvironment's top-level creation URL.
            top_level_creation_url = parent_environment.top_level_creation_url().value();

            // 3. Set topLevelOrigin to parentEnvironment's top-level origin.
            top_level_origin = parent_environment.top_level_origin().value();
        }

        // 10. Set up a window environment settings object with creationURL, realmExecutionContext,
        //     navigationParams's reserved environment, topLevelCreationURL, and topLevelOrigin.
        if (navigation_params.reserved_environment.has_value())
            existing_environment_id = navigation_params.reserved_environment->id;
        window->set_up_a_window_environment_settings_object(move(existing_environment_id), top_level_creation_url);

        // https://html.spec.whatwg.org/multipage/browsing-the-web.html#make-active
        // 4. Set window's relevant settings object's execution ready flag.
        // NB: The process that creates the document sets the flag once it has made the document active.
        window->relevant_settings_object().set_execution_ready_flag(false);
        window_initialization = Web::HTML::NewWindow {
            .has_reserved_environment = navigation_params.reserved_environment.has_value(),
            .top_level_creation_url = move(top_level_creation_url),
            .top_level_origin = move(top_level_origin),
            .agent_cluster_id = agent->agent_cluster_id(),
            .cross_origin_isolation_mode = agent->agent_cluster_cross_origin_isolation_mode(),
        };
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#set-up-a-window-environment-settings-object
    // 4.1. Set settings object's id to reservedEnvironment's id, target browsing context to reservedEnvironment's
    //      target browsing context, and active service worker to reservedEnvironment's active service worker.
    // 5. Otherwise, set settings object's id to a new unique opaque string, settings object's target browsing context
    //    to null, and settings object's active service worker to null.
    // NB: The service worker registry holds the active service worker of each environment.
    Optional<Web::ServiceWorker::ServiceWorkerDescriptor> active_service_worker;
    auto const& window_environment_id = window->relevant_settings_object().id();
    if (navigation_params.reserved_environment.has_value()) {
        active_service_worker = ServiceWorkerRegistry::reserved_client_became_window(navigation_params.reserved_environment->id, window_environment_id);
        if (navigation_params.reserved_environment_lifetime)
            navigation_params.reserved_environment_lifetime->did_become_window();
    }

    // https://w3c.github.io/ServiceWorker/#control-and-use-window-client
    // When a window client is created in the process of the browsing context's navigation:
    // If the fetch is routed through HTTP fetch, the window client's active service worker is set to the result of the
    // service worker registration matching. Otherwise, if the created document's origin is an opaque origin or not the
    // same as its creator document's origin, the window client's active service worker is set to null. Otherwise, it is
    // set to the creator document's service worker client's active service worker.
    // NOTE: For an initial replacement navigation, the initial window client that was created when the browsing context
    //       was created is reused, but the active service worker is determined by the same behavior as above.
    // NOTE: Sandboxed iframes without the sandboxing directives, allow-same-origin and allow-scripts, result in having
    //       the active service worker value of null as their origin is an opaque origin.
    // AD-HOC: The steps above give a document that was fetched through HTTP fetch the registration that its URL
    //         matched, also when a response's Content Security Policy sandboxes it into an opaque origin.
    //         https://github.com/w3c/ServiceWorker/issues/1390
    if (navigation_params.origin.is_opaque() && Web::Fetch::Infrastructure::is_http_or_https_scheme(creation_url->scheme())) {
        ServiceWorkerRegistry::client_has_no_active_service_worker(window_environment_id);
        active_service_worker = {};
    }

    // NB: The creator document of a child navigable's document is its container's node document.
    // FIXME: Find the creator document of a top-level navigable's document.
    if (!Web::Fetch::Infrastructure::is_http_or_https_scheme(creation_url->scheme())) {
        auto const* creator = container_document();
        if (creator && !navigation_params.origin.is_opaque() && navigation_params.origin.is_same_origin(creator->origin())) {
            active_service_worker = ServiceWorkerRegistry::client_inherits_active_service_worker(window_environment_id, creator->relevant_global_object().relevant_settings_object().id());
        } else {
            // NB: A reused initial about:blank window took its creator's active service worker, which its navigation
            //     replaces.
            ServiceWorkerRegistry::client_has_no_active_service_worker(window_environment_id);
            active_service_worker = {};
        }
    }

    auto const& agent = window->agent();
    auto const* request = navigation_params.request.ptr();
    auto const* referrer = request ? request->referrer().get_pointer<URL::URL>() : nullptr;
    Optional<HTTP::CacheMode> navigation_cache_mode;
    if (request) {
        navigation_cache_mode = HTTP::CacheMode::Default;
        if (request->cache_mode() == HTTP::CacheMode::Reload || request->cache_mode() == HTTP::CacheMode::ForceCache)
            navigation_cache_mode = request->cache_mode();
    }

    // 21. If fetchTimingInfo is not null:
    //     1. Let redirectCount be 0.
    // NB: The document's agent checks fetchTimingInfo, and runs step 3 with redirectCount.
    u16 redirect_count = 0;

    //     2. If navigationParams's response's redirect taint is "same-origin", or all of the following are true:
    //        - navigationParams's request's client is null, or navigationParams's request's referrer is not
    //          "no-referrer", and
    //        - navigation TAO check given navigationParams's response and navigationParams's origin returns success,
    //        then set redirectCount to navigationParams's request's redirect count.
    if (request && (navigation_params.response->redirect_taint() == Web::Fetch::Infrastructure::RedirectTaint::SameOrigin || ((!request->client().has_value() || request->referrer() != Web::Fetch::Infrastructure::RequestReferrer::NoReferrer) && Web::Fetch::Fetching::navigation_tao_check(*navigation_params.response, navigation_params.origin))))
        redirect_count = request->redirect_count();

    Web::HTML::DocumentInitialization initialization {
        .document_id = document_id,
        .creation_url = *creation_url,
        .origin = navigation_params.origin,
        .sandboxing_flags = navigation_params.final_sandboxing_flag_set,
        .opener_policy = navigation_params.opener_policy,
        .permissions_policy = move(permissions_policy),
        .window = window_initialization.release_value(),
        .environment_id = window->relevant_settings_object().id(),
        .active_service_worker = move(active_service_worker),
        .agent_cluster_is_origin_keyed = agent.agent_cluster_is_origin_keyed() || navigation_params.origin.is_opaque() || agent.agent_cluster_cross_origin_isolation_mode() != Web::HTML::CrossOriginIsolationMode::None,
        .new_browsing_context_group_id = {},
        .popup_sandboxing_flags = browsing_context->popup_sandboxing_flag_set(),
        .referrer = referrer ? Optional<URL::URL> { *referrer } : Optional<URL::URL> {},
        .navigation_cache_mode = navigation_cache_mode,
        .http_status = request && Web::Fetch::Infrastructure::is_http_or_https_scheme(creation_url->scheme()) ? navigation_params.response->status() : static_cast<u16>(0),
        .text_directive_user_activation = request && request->text_directive_user_activation(),
        .browsing_context_group_has_multiple_contexts = request && request->browsing_context_group_has_multiple_contexts(),
        .redirect_count = redirect_count,
    };
    if (browsing_context.ptr() != &active_browsing_context())
        initialization.new_browsing_context_group_id = browsing_context->group()->id();

    // 9. Let document be a new Document, with
    //    origin: navigationParams's origin
    //    browsing context: browsingContext
    //    policy container: navigationParams's policy container
    //    permissions policy: permissionsPolicy
    //    active sandboxing flag set: navigationParams's final sandboxing flag set
    //    opener policy: navigationParams's cross-origin opener policy
    //    URL: creationURL
    // NB: The Hub holds the policy container's embedder policy and CSP-derived sandboxing flags.
    auto document = CanonicalDocument::create(initialization.document_id, initialization.creation_url, initialization.origin, browsing_context, window.release_nonnull(), initialization.sandboxing_flags, CanonicalDocument::IsInitialAboutBlank::No);
    document->set_navigable({}, this);
    document->set_opener_policy(initialization.opener_policy);
    document->set_embedder_policy(navigation_params.policy_container->embedder_policy);
    document->set_csp_derived_sandboxing_flags(navigation_params.policy_container->csp_list.csp_derived_sandboxing_flags());
    document->set_permissions_policy(initialization.permissions_policy);

    // 17. Set document's internal ancestor origin objects list to the result of running the internal ancestor origin
    //     objects list creation steps given document and navigationParams's iframe element referrer policy.
    if (auto const* container_document = this->container_document())
        initialization.container_document_origins = container_document->origins_as_container_document();
    document->set_internal_ancestor_origin_objects_list(Web::DOM::internal_ancestor_origin_objects_list_creation_steps(document->origin(), initialization.container_document_origins, navigation_params.iframe_element_referrer_policy));
    initialization.internal_ancestor_origin_objects_list = document->internal_ancestor_origin_objects_list();

    // 22. Return document.
    return { move(document), move(initialization) };
}

// NB: A document without a host lost it as its page closed, which tore down what the Hub kept for the document.
static void extension_document_did_go_away(CanonicalDocument const& document)
{
    auto const& host = document.host();
    if (!host)
        return;
    host->forget_extension_click(document.id());
    ExtensionIdentity::document_did_go_away(*host, document.id());
    ExtensionPorts::document_did_go_away(*host, document.id());
}

static void web_navigation_document_did_go_away(CanonicalDocument const& document)
{
    if (auto const& host = document.host())
        ExtensionWebNavigation::document_did_go_away(*host, document.id());
}

static void display_capture_document_did_go_away(CanonicalDocument const& document)
{
    if (auto const& host = document.host())
        DisplayCaptureManager::the().document_did_go_away(*host, document.id());
}

CanonicalNavigable::~CanonicalNavigable()
{
    if (m_active_session_history_entry) {
        if (auto const& document = m_active_session_history_entry->document_state->document) {
            extension_document_did_go_away(*document);
            web_navigation_document_did_go_away(*document);
            display_capture_document_did_go_away(*document);
        }
        m_active_session_history_entry->document_state->document = nullptr;
    }
}

bool CanonicalNavigable::has_remote_host() const
{
    if (!m_parent || !m_active_session_history_entry || !active_document().host())
        return false;
    return active_document().host() != reporting_page();
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-top
CanonicalTraversable& CanonicalNavigable::top_level_traversable()
{
    // 1. Let navigable be inputNavigable.
    auto* navigable = this;

    // 2. While navigable's parent is not null, set navigable to navigable's parent.
    while (navigable->parent())
        navigable = navigable->parent();

    // 3. Return navigable.
    VERIFY(navigable->is_top_level_traversable());
    return static_cast<CanonicalTraversable&>(*navigable);
}

CanonicalTraversable const& CanonicalNavigable::top_level_traversable() const
{
    return const_cast<CanonicalNavigable&>(*this).top_level_traversable();
}

CanonicalNavigable& CanonicalNavigable::append_child(NonnullOwnPtr<CanonicalNavigable> child)
{
    VERIFY(!child->m_parent);
    child->m_parent = this;
    m_children.append(move(child));
    return *m_children.last();
}

NonnullOwnPtr<CanonicalNavigable> CanonicalNavigable::remove_child(CanonicalNavigable& child)
{
    for (size_t i = 0; i < m_children.size(); ++i) {
        if (m_children[i].ptr() != &child)
            continue;

        auto removed_child = m_children.take(i);
        VERIFY(removed_child->m_parent == this);
        removed_child->m_parent = nullptr;
        return removed_child;
    }

    VERIFY_NOT_REACHED();
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-target-name
Utf16String const& CanonicalNavigable::target_name() const
{
    // A navigable's target name is its active session history entry's document state's navigable target name.
    return active_session_history_entry()->document_state->navigable_target_name;
}

bool CanonicalNavigable::is_ancestor_of(CanonicalNavigable const& potential_descendant) const
{
    for (auto const* parent = potential_descendant.parent(); parent; parent = parent->parent()) {
        if (parent == this)
            return true;
    }
    return false;
}

// https://html.spec.whatwg.org/multipage/interaction.html#fully-active-descendant-of-a-top-level-traversable-with-user-attention
bool CanonicalNavigable::active_document_is_fully_active_descendant_of_a_top_level_traversable_with_user_attention() const
{
    // A Document d is a fully active descendant of a top-level traversable with user attention when d is fully active
    // and d's node navigable's top-level traversable has user attention.
    // NB: The process hosting the active document reports whether it is fully active. A lost document has no host, and
    //     is not fully active whatever its host last reported.
    if (!active_document().host())
        return false;
    return m_hosted_state.has_value() && m_hosted_state->active_document_is_fully_active && top_level_traversable().has_user_attention();
}

// https://html.spec.whatwg.org/multipage/interaction.html#activation-notification
void CanonicalNavigable::run_activation_notification_steps_for_active_document(HashTable<Web::HTML::CrossProcessId>& notified_document_ids) const
{
    auto const& document = active_document();

    // 2. Let windows be « document's relevant global object ».
    // NB: Each window is held as the navigable it is the active window of, since that navigable's replicated state
    //     carries the window's sticky activation.
    Vector<CanonicalNavigable const*> windows { this };

    // 3. Extend windows with the active window of each of document's ancestor navigables.
    for (auto const* ancestor = parent(); ancestor; ancestor = ancestor->parent())
        windows.append(ancestor);

    // 4. Extend windows with the active window of each of document's descendant navigables, filtered to include only
    //    those navigables whose active document's origin is same origin with document's origin.
    for_each_in_subtree([&](CanonicalNavigable const& descendant) {
        if (descendant.active_document().origin().is_same_origin(document.origin()))
            windows.append(&descendant);
        return IterationDecision::Continue;
    });

    // 5. For each window of windows:
    for (auto const* navigable : windows) {
        auto const& window_document = navigable->active_document();

        // 3. Set window's has sticky activation to true.
        navigable->give_sticky_activation_to_window_of(window_document);

        // NB: The page hosting the window's document runs the steps for its own copy of the window. Running them again
        //     for the same input changes nothing, so a window already notified for it is skipped.
        if (notified_document_ids.set(window_document.id()) != HashSetResult::InsertedNewEntry)
            continue;
        if (auto const& host = window_document.host())
            host->notify_about_user_activation(window_document.id());
    }
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#familiar-with
// NB: Stated on the navigables whose active browsing contexts are compared, as in the renderer.
bool CanonicalNavigable::is_familiar_with(CanonicalNavigable const& other) const
{
    // A browsing context A is familiar with a second browsing context B if the following algorithm returns true:
    auto const& A = *this;
    auto const& B = other;

    // 1. If A's active document's origin is same origin with B's active document's origin, then return true.
    if (A.active_document().origin().is_same_origin(B.active_document().origin()))
        return true;

    // 2. If A's top-level browsing context is B, then return true.
    if (&A.top_level_traversable() == &B)
        return true;

    // 3. If B is an auxiliary browsing context and A is familiar with B's opener browsing context, then return true.
    if (B.active_browsing_context().is_auxiliary()) {
        if (auto opener = B.active_browsing_context().opener_browsing_context()) {
            if (auto const* opener_navigable = CanonicalTraversable::navigable_with_active_browsing_context(*opener); opener_navigable && A.is_familiar_with(*opener_navigable))
                return true;
        }
    }

    // 4. If there exists an ancestor browsing context of B whose active document has the same origin as the active document of A, then return true.
    // NOTE: This includes the case where A is an ancestor browsing context of B.
    for (auto const* ancestor = B.parent(); ancestor; ancestor = ancestor->parent()) {
        if (ancestor->active_document().origin().is_same_origin(A.active_document().origin()))
            return true;
    }

    // 5. Return false.
    return false;
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#the-rules-for-choosing-a-navigable
CanonicalNavigable::ChosenTopLevelTraversable CanonicalNavigable::choose_a_new_top_level_traversable(WebContentPage& current_page, Utf16View name, bool no_opener, Optional<URL::URL> current_document_base_url, Web::HTML::CrossProcessId id, Web::HTML::CrossProcessId document_id)
{
    // NB: The branch in which the user agent creates a new top-level traversable. The renderer runs the rules up to it,
    //     and runs the branch for its page of the traversable with the windowType returned here.
    auto& current_navigable = *this;

    // NB: sandboxingFlagSet is currentNavigable's active document's active sandboxing flag set.
    auto sandboxing_flag_set = current_navigable.active_document().active_sandboxing_flag_set();

    // 1. Consume user activation of currentNavigable's active window.
    // NB: The UI process holds the activation of the input it delivered to the page hosting currentNavigable.
    current_page.consume_transient_user_activation();

    // 2. Set windowType to "new and unrestricted".
    auto window_type = Web::HTML::WindowType::NewAndUnrestricted;

    // 3. Let currentDocument be currentNavigable's active document.
    auto& current_document = current_navigable.active_document();

    // 4. If currentDocument's opener policy's value is "same-origin" or "same-origin-plus-COEP", and currentDocument's
    //    origin is not same origin with currentDocument's relevant settings object's top-level origin, then:
    // NB: A document whose top-level browsing context was discarded has no top-level origin to be same origin with.
    auto top_level_origin = current_document.relevant_global_object().relevant_settings_object().top_level_origin();
    if ((current_document.opener_policy().value == Web::HTML::OpenerPolicyValue::SameOrigin || current_document.opener_policy().value == Web::HTML::OpenerPolicyValue::SameOriginPlusCOEP)
        && (!top_level_origin.has_value() || !current_document.origin().is_same_origin(*top_level_origin))) {
        // 1. Set noopener to true.
        no_opener = true;

        // 2. Set name to "_blank".
        name = u"_blank"sv;

        // 3. Set windowType to "new with no opener".
        window_type = Web::HTML::WindowType::NewWithNoOpener;
    }
    // NOTE: In the presence of an opener policy, nested documents that are cross-origin with their top-level browsing
    //       context's active document always set noopener to true.

    // 5. Let targetName be the empty string.
    Utf16String target_name;

    // 6. If name is not an ASCII case-insensitive match for "_blank", then set targetName to name.
    if (!name.equals_ignoring_ascii_case(u"_blank"sv))
        target_name = Utf16String::from_utf16(name);

    // 9. If sandboxingFlagSet's sandbox propagates to auxiliary browsing contexts flag is set, then all the flags that are
    //    set in sandboxingFlagSet must be set in chosen's active browsing context's popup sandboxing flag set.
    // AD-HOC: Done as chosen is created, so that its initial about:blank document is sandboxed.
    //         See https://github.com/whatwg/html/issues/13334
    Web::HTML::SandboxingFlagSet popup_sandboxing_flags {};
    if (has_flag(sandboxing_flag_set, Web::HTML::SandboxingFlagSet::SandboxPropagatesToAuxiliaryBrowsingContexts))
        popup_sandboxing_flags = sandboxing_flag_set;

    // 7. If noopener is true, then set chosen to the result of creating a new top-level traversable given null and targetName.
    // 8. Otherwise:
    //    1. Set chosen to the result of creating a new top-level traversable given currentNavigable's active browsing
    //       context, targetName, and currentNavigable.
    // NB: The about:blank document created with an opener takes the opener's document base URL, which the renderer
    //     sends, as the UI process does not hold it.
    auto opener = no_opener ? Optional<CanonicalNavigable&> {} : current_navigable;
    auto initial_history_entry = Web::HTML::create_initial_session_history_entry_descriptor(Application::the().allocate_ui_process_cross_process_id(), Application::the().allocate_ui_process_cross_process_id(), opener.has_value() ? move(current_document_base_url) : Optional<URL::URL> {}, move(target_name));
    auto& chosen = CanonicalTraversable::create_a_new_top_level_traversable(id, opener, move(initial_history_entry), document_id, {}, popup_sandboxing_flags);

    //    2. If sandboxingFlagSet's sandboxed navigation browsing context flag is set, then set chosen's active browsing
    //       context's one permitted sandboxed navigator to currentNavigable's active browsing context.
    // AD-HOC: For a noopener popup too. See https://github.com/whatwg/html/issues/12297
    if (has_flag(sandboxing_flag_set, Web::HTML::SandboxingFlagSet::SandboxedNavigation))
        chosen.active_browsing_context().set_the_one_permitted_sandboxed_navigator(current_navigable.active_browsing_context());

    // 10. Set chosen's is created by web content to true.
    chosen.set_is_created_by_web_content(true);

    return { chosen, window_type };
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#allowed-to-navigate
bool CanonicalNavigable::allowed_by_sandboxing_to_navigate(CanonicalNavigable const& target, Web::InitiatorSourceSnapshot const& source_snapshot_params) const
{
    auto const& source = *this;

    // 1. If source is target, then return true.
    if (&source == &target)
        return true;

    // 2. If source is an ancestor of target, then return true.
    if (source.is_ancestor_of(target))
        return true;

    // 3. If target is a top-level traversable and is an ancestor of source:
    if (target.is_top_level_traversable() && target.is_ancestor_of(source)) {
        // 1. If sourceSnapshotParams's has transient activation is true, and sourceSnapshotParams's sandboxing flags's
        //    sandboxed top-level navigation with user activation browsing context flag is set, then return false.
        if (source_snapshot_params.has_transient_activation
            && has_flag(source_snapshot_params.sandboxing_flags, Web::HTML::SandboxingFlagSet::SandboxedTopLevelNavigationWithUserActivation)) {
            return false;
        }

        // 2. If sourceSnapshotParams's has transient activation is false, and sourceSnapshotParams's sandboxing flags's
        //    sandboxed top-level navigation without user activation browsing context flag is set, then return false.
        if (!source_snapshot_params.has_transient_activation
            && has_flag(source_snapshot_params.sandboxing_flags, Web::HTML::SandboxingFlagSet::SandboxedTopLevelNavigationWithoutUserActivation)) {
            return false;
        }

        // 3. Return true.
        return true;
    }

    // 4. If target is a top-level traversable and source is the one permitted sandboxed navigator of target, then return
    //    true.
    if (target.is_top_level_traversable() && target.active_browsing_context().the_one_permitted_sandboxed_navigator() == &source.active_browsing_context())
        return true;

    // 5. If sourceSnapshotParams's sandboxing flags's sandboxed navigation browsing context flag is set, then return false.
    if (has_flag(source_snapshot_params.sandboxing_flags, Web::HTML::SandboxingFlagSet::SandboxedNavigation))
        return false;

    // 6. Return true.
    return true;
}

Web::PermissionsPolicy::PermissionsPolicy CanonicalNavigable::create_a_permissions_policy_from_a_response(URL::Origin const& origin, HTTP::HeaderList const& response_header_list) const
{
    if (!m_container.has_value())
        return Web::PermissionsPolicy::create_a_permissions_policy_for_a_navigable_from_response({}, origin, response_header_list);

    Web::PermissionsPolicy::NavigableContainerPolicyInputs container { m_container->node_document->permissions_policy(), m_container->node_document->origin(), m_container->element.container_policy };
    return Web::PermissionsPolicy::create_a_permissions_policy_for_a_navigable_from_response(container, origin, response_header_list);
}

Web::HTML::TargetSnapshotParams CanonicalNavigable::snapshot_target_snapshot_params() const
{
    auto container = this->container();

    // To snapshot target snapshot params given a navigable targetNavigable, return a new target snapshot params with:
    return {
        // sandboxing flags
        //     the result of determining the creation sandboxing flags given targetNavigable's active browsing context
        //     and targetNavigable's container
        .sandboxing_flags = determine_the_creation_sandboxing_flags(active_browsing_context(), container),

        // iframe element referrer policy
        //     the result of determining the iframe element referrer policy given targetNavigable's container
        .iframe_element_referrer_policy = container.has_value() ? container->element.iframe_referrer_policy : Web::ReferrerPolicy::ReferrerPolicy::EmptyString,
    };
}

IterationDecision CanonicalNavigable::for_each_in_inclusive_subtree(Function<IterationDecision(CanonicalNavigable&)> const& callback)
{
    if (callback(*this) == IterationDecision::Break)
        return IterationDecision::Break;

    return for_each_in_subtree(callback);
}

IterationDecision CanonicalNavigable::for_each_in_subtree(Function<IterationDecision(CanonicalNavigable&)> const& callback)
{
    for (auto const& child : m_children) {
        if (child->for_each_in_inclusive_subtree(callback) == IterationDecision::Break)
            return IterationDecision::Break;
    }

    return IterationDecision::Continue;
}

IterationDecision CanonicalNavigable::for_each_in_inclusive_subtree(Function<IterationDecision(CanonicalNavigable const&)> const& callback) const
{
    if (callback(*this) == IterationDecision::Break)
        return IterationDecision::Break;

    return for_each_in_subtree(callback);
}

IterationDecision CanonicalNavigable::for_each_in_subtree(Function<IterationDecision(CanonicalNavigable const&)> const& callback) const
{
    for (auto const& child : m_children) {
        if (child->for_each_in_inclusive_subtree(callback) == IterationDecision::Break)
            return IterationDecision::Break;
    }

    return IterationDecision::Continue;
}

WebContentPage& CanonicalNavigable::remote_host() const
{
    VERIFY(has_remote_host());
    return *active_document().host();
}

void CanonicalNavigable::hand_pending_webdriver_commands_to(WebContentPage& new_host)
{
    auto& traversable = top_level_traversable();
    auto old_host = traversable.page_hosting(*this);
    if (!old_host)
        return;
    if (auto view = traversable.view(); view.has_value())
        view->move_pending_webdriver_commands_to_new_host({}, id(), *old_host, new_host);
}

static auto const serialized_file_origin = "file://"sv;

// The serialized origin of a URL a document can be fetched from, or nothing for a URL that holds its own content, and for
// a blob: URL of an opaque origin.
static Optional<String> serialized_origin_of_fetched_url(URL::URL const& url)
{
    if (url.scheme() == "blob"sv) {
        auto origin = url.origin();
        if (origin.is_file_origin())
            return String::from_utf8_without_validation(serialized_file_origin.bytes());
        if (origin.is_opaque())
            return {};
        return origin.serialize();
    }
    if (url.scheme().is_one_of("http"sv, "https"sv) || URL::is_extension_scheme(url.scheme()))
        return url.origin().serialize();
    if (url.scheme() == "file"sv)
        return String::from_utf8_without_validation(serialized_file_origin.bytes());
    return {};
}

static bool is_serialized_origin_of_extension(String const& origin)
{
    auto origin_url = URL::Parser::basic_parse(origin);
    return origin_url.has_value() && URL::is_extension_scheme(origin_url->scheme());
}

// Whether the navigation to the document was started by the extension page, by the navigable's own document, or by a
// document between them, which is a page of the extension or is hosted with its sandboxed documents. A page that
// embeds the extension page can navigate the frames in it as well.
static bool was_made_within_extension_page(CanonicalNavigable const& navigable, CanonicalDocument const& document, CanonicalNavigable const& extension_page, String const& origin, Optional<URL::Origin> const& initiator_origin)
{
    if (!initiator_origin.has_value())
        return false;
    auto host = document.browsing_context().top_level_browsing_context().group()->process_hosting_sandboxed_documents_of_origin(origin);
    for (auto const* candidate = &navigable; candidate; candidate = candidate->parent()) {
        auto const& initiator = candidate->active_document();
        if (initiator.origin() == *initiator_origin) {
            if (initiator.extension_uuid().has_value())
                return initiator.origin().serialize() == origin;
            return host && initiator.host() && &initiator.host()->client() == host;
        }
        if (candidate == &extension_page)
            break;
    }
    return false;
}

// The origin whose sandboxed documents a sandboxed document is hosted with: that of its URL when it was fetched, or
// that of the nearest ancestor fetched so when it holds what its embedder gave it, as a srcdoc or data: URL iframe
// does. Any other document stays with its initiator, as an about:blank document can, since nothing else can script it.
static Optional<String> origin_of_sandboxed_document(CanonicalNavigable const& navigable, CanonicalDocument const& document, Optional<URL::Origin> const& initiator_origin)
{
    if (!document.origin().is_opaque() || !has_flag(document.active_sandboxing_flag_set(), Web::HTML::SandboxingFlagSet::SandboxedOrigin))
        return {};

    auto const& url = document.creation_url();
    if (auto origin = serialized_origin_of_fetched_url(url); origin.has_value())
        return origin;
    if (!Web::HTML::url_matches_about_srcdoc(url) && url.scheme() != "data"sv)
        return {};

    for (auto const* ancestor = navigable.parent(); ancestor; ancestor = ancestor->parent()) {
        auto const& ancestor_url = ancestor->active_document().creation_url();
        auto origin = serialized_origin_of_fetched_url(ancestor_url);
        // NB: What a document of a blob: URL of an opaque origin gave its frames stays with that document.
        if (!origin.has_value() && ancestor_url.scheme() == "blob"sv)
            return {};
        if (!origin.has_value())
            continue;
        // NB: The process that hosts the sandboxed documents of an extension's pages loads the files of the extension,
        //     so a document that an embedder of the page put into one of its frames stays with its initiator.
        if (is_serialized_origin_of_extension(*origin) && !was_made_within_extension_page(navigable, document, *ancestor, *origin, initiator_origin))
            return {};
        return origin;
    }
    return {};
}

// The extension whose pages' sandboxed documents the sandboxed document is hosted with, if it is one of them or holds
// what one of them gave it.
static RefPtr<Extension> extension_of_sandboxed_document(CanonicalNavigable const& navigable, CanonicalDocument const& document, Optional<URL::Origin> const& initiator_origin)
{
    auto origin = origin_of_sandboxed_document(navigable, document, initiator_origin);
    if (!origin.has_value())
        return nullptr;
    if (!is_serialized_origin_of_extension(*origin))
        return nullptr;
    return Application::extension_registry().extension_for_url(*URL::Parser::basic_parse(*origin));
}

static RefPtr<WebContentClient> lowest_process_hosting_only_tabs_like(CanonicalDocument const& document, BrowsingSession const& session)
{
    RefPtr<WebContentClient> process;
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (&client.session() == &session && client.is_open() && !client.has_requested_close() && client.has_hosted_only_tabs_like(document) && (!process || client.child_id() < process->child_id()))
            process = client;
        return IterationDecision::Continue;
    });
    return process;
}

RefPtr<WebContentClient> CanonicalNavigable::process_to_host_for_site_isolation(CanonicalDocument const& document, Optional<URL::Origin> const& initiator_origin) const
{
    RefPtr<WebContentPage> page_holding_navigable = parent() ? reporting_page() : top_level_traversable().page_hosting(*this);
    RefPtr<WebContentClient> process_holding_navigable = page_holding_navigable ? &page_holding_navigable->client() : nullptr;

    // An agent runs in one process: its documents go where it is hosted.
    if (auto process = document.relevant_global_object().agent().hosting_process())
        return process;

    // Documents that are not isolated go with the page holding the navigable.
    if (Application::the().tab_processes() == TabProcesses::PerTabWithoutSiteIsolation)
        return process_holding_navigable;

    // A sandboxed document stays out of its initiator's process, and the sandboxed documents of an origin share one
    // process rather than having a process per agent cluster. A traversable's first document can still take the process
    // its initial about:blank came with, below.
    auto sandboxed_origin = origin_of_sandboxed_document(*this, document, initiator_origin);
    if (sandboxed_origin.has_value()) {
        if (auto process = document.browsing_context().top_level_browsing_context().group()->process_hosting_sandboxed_documents_of_origin(*sandboxed_origin))
            return process;
        if (parent())
            return nullptr;
    }

    // A tab goes to a process that has hosted only tabs of its origin that are origin-keyed just as it is, or of its
    // site if the user chose so, to share what the process holds. Nothing else can reach a browsing context group of
    // one, whereas an opener could make a process it can connect to host the tab. A tab recovering from a crash gets a
    // process of its own, so that it can't take the tabs it joins down with it again.
    if (!parent() && process_holding_navigable && document.may_share_a_process_with_tabs_of_its_origin()
        && document.browsing_context().top_level_browsing_context().group()->browsing_context_set().size() == 1
        && !top_level_traversable().has_page_standing_in_for_lost_document()
        && Application::the().tabs_may_share_processes()) {
        if (auto process = lowest_process_hosting_only_tabs_like(document, process_holding_navigable->session()))
            return process;
    }

    // Any other opaque origin keys an agent cluster of its own, which nothing but the documents it was created from can
    // address: it goes with the initiator's agent. A traversable's document of an opaque origin that no such agent
    // hosts, as a file's opened from the browser's UI is, keeps the process of a document of an opaque origin.
    // NB: The document of a blob: URL was created from what the origin of the URL's entry holds, whoever navigates to it,
    //     so it goes with the agent of that origin instead, or to a process of its own.
    if (document.origin().is_opaque() && !sandboxed_origin.has_value()) {
        auto const& url = document.creation_url();
        auto const is_from_blob_url = url.scheme() == "blob"sv;
        if (auto creator_origin = is_from_blob_url ? Optional<URL::Origin> { url.origin() } : initiator_origin; creator_origin.has_value()) {
            if (auto creator_agent = document.browsing_context().top_level_browsing_context().group()->similar_origin_window_agent_for(*creator_origin)) {
                if (auto process = creator_agent->hosting_process())
                    return process;
            }
        }
        if (is_from_blob_url)
            return nullptr;
        if (!parent() && active_document().origin().is_opaque())
            return process_holding_navigable;
    }

    // A traversable's first document takes the process its initial about:blank came with, unless that document
    // inherited its creator's origin and shares the creator's process, or a browsing context group switch leaves the
    // initial about:blank's group. A noopener popup's initial about:blank came with the process of the document that
    // opened it, which hosts the popup only if all that it has hosted is tabs like it.
    if (!parent() && active_document().is_initial_about_blank() && active_document().origin().is_opaque() && !active_browsing_context().is_auxiliary() && &document.browsing_context() == &active_browsing_context()) {
        if (process_holding_navigable && process_holding_navigable->has_hosted_documents_unlike(document))
            return nullptr;
        return process_holding_navigable;
    }

    return nullptr;
}

// A process that has hosted local file content may read local files, so site isolation has it host no content a site
// could have made: only local file content, documents of its origin, documents local file content made from what it
// holds, and about:blank documents no other process can reach. Local file content goes to no other process.
// Likewise, a process that has hosted a WebUI's documents may speak for that WebUI, so it hosts only that WebUI's
// documents and about:blank documents no other process can reach, and a WebUI's documents go to no other process. The
// same goes for a WebExtension's pages, which all go to the one process that hosts the extension's pages, if there is
// one already.
RefPtr<WebContentClient> CanonicalNavigable::process_to_host(CanonicalDocument const& document, Optional<URL::Origin> const& initiator_origin) const
{
    auto process = process_to_host_for_site_isolation(document, initiator_origin);

    // NB: Without site isolation, every document stays with the process holding its navigable, local file content and
    //     WebUI documents too, and that process may then read local files or speak for the WebUI for as long as it lives.
    if (Application::the().tab_processes() == TabProcesses::PerTabWithoutSiteIsolation)
        return process;
    auto process_has_hosted_local_file_content = process && process->has_hosted_local_file_content();
    auto process_has_hosted_web_ui = process && process->hosted_web_ui().has_value();
    auto process_has_hosted_extension = process && process->hosted_extension_uuid().has_value();
    auto process_has_hosted_sandboxed_documents_of_an_extension = process && process->has_hosted_sandboxed_documents_of_an_extension();

    if (document.web_ui_host().has_value())
        return process && process->hosted_web_ui() == document.web_ui_host() ? process : nullptr;
    if (auto const& extension_uuid = document.extension_uuid(); extension_uuid.has_value()) {
        // NB: A process that acted for an extension that unloaded since acts for none, even if it loaded again.
        if (process && process->hosted_extension() && process->hosted_extension_uuid() == extension_uuid)
            return process;
        // NB: A top-level navigable has no reporting page, but the view that displays it is as private as its tab.
        Optional<IsPrivate> is_private;
        if (auto reporting_page = this->reporting_page())
            is_private = reporting_page->client().is_private();
        else if (auto view = top_level_traversable().view(); view.has_value())
            is_private = view->is_private();
        if (!is_private.has_value())
            return nullptr;
        return WebContentClient::process_hosting_extension(*extension_uuid, *is_private);
    }
    // NB: The sandboxed documents of an extension's pages load the files of the extension as those pages do, so they
    //     go only to the process that hosts them, which no other document made it host. A process that hosted them for
    //     an extension that unloaded since hosts no more of them, even if the extension loaded again.
    if (auto extension = extension_of_sandboxed_document(*this, document, initiator_origin)) {
        auto host = document.browsing_context().top_level_browsing_context().group()->process_hosting_sandboxed_documents_of_origin(*origin_of_sandboxed_document(*this, document, initiator_origin));
        return host && host->extension_of_hosted_sandboxed_documents() == extension ? host : nullptr;
    }
    if (document.is_local_file_content())
        return process_has_hosted_local_file_content ? process : nullptr;
    if (!process_has_hosted_local_file_content && !process_has_hosted_web_ui && !process_has_hosted_extension && !process_has_hosted_sandboxed_documents_of_an_extension)
        return process;
    if (process_has_hosted_local_file_content && document.origin().is_file_origin())
        return process;

    // An agent runs in one process, and one the process hosts was let in with the documents it has there.
    if (document.relevant_global_object().agent().hosting_process() == process)
        return process;

    // An about:blank document of an agent no process hosts yet is empty, and nothing else can script it. The browser's
    // UI creates one between documents.
    auto const& url = document.creation_url();
    if (Web::HTML::url_matches_about_blank(url))
        return process;

    auto is_made_from_what_its_initiator_holds = Web::HTML::url_matches_about_srcdoc(url) || url.scheme() == "data"sv;
    if (process_has_hosted_local_file_content && is_made_from_what_its_initiator_holds && initiator_origin.has_value() && initiator_origin->is_file_origin())
        return process;
    return nullptr;
}

ErrorOr<NonnullRefPtr<WebContentPage>> CanonicalNavigable::obtain_page_to_host(CanonicalDocument const& document, Optional<URL::Origin> const& initiator_origin)
{
    auto page = TRY(obtain_page_to_host_in(process_to_host(document, initiator_origin)));
    if (Application::the().tab_processes() != TabProcesses::PerTabWithoutSiteIsolation) {
        if (auto origin = origin_of_sandboxed_document(*this, document, initiator_origin); origin.has_value()) {
            document.browsing_context().top_level_browsing_context().group()->set_process_hosting_sandboxed_documents_of_origin(*origin, page->client());
            // NB: A sandboxed srcdoc or data: URL iframe of local file content loads files as that content can.
            if (*origin == serialized_file_origin)
                page->client().set_has_hosted_local_file_content();
            if (auto extension = extension_of_sandboxed_document(*this, document, initiator_origin))
                page->client().set_extension_of_hosted_sandboxed_documents(*extension);
        }
    }
    if (document.is_local_file_content())
        page->client().set_has_hosted_local_file_content();
    // NB: Without site isolation, no process hosts an extension's pages alone, so none may act for the extension.
    if (auto const& extension_uuid = document.extension_uuid(); extension_uuid.has_value() && Application::the().tab_processes() != TabProcesses::PerTabWithoutSiteIsolation)
        page->client().set_hosted_extension_uuid(*extension_uuid);
    if (auto const& web_ui_host = document.web_ui_host(); web_ui_host.has_value()) {
        page->client().set_hosted_web_ui(*web_ui_host);
        // NB: The page took the view's preferences before it hosted the WebUI, so it now takes the interface theme.
        page->async_set_preferred_color_scheme(Application::the().interface_color_scheme());
    }
    return page;
}

ErrorOr<NonnullRefPtr<WebContentPage>> CanonicalNavigable::obtain_page_to_host_in(RefPtr<WebContentClient> host)
{
    auto& traversable = top_level_traversable();
    if (!parent())
        return traversable.obtain_page_to_host_traversable(move(host));

    // A page beginning to host the navigable starts from a document standing in for the current entry's.
    auto current_entry_descriptor = [&] {
        // NB: Until the update for its creation, the navigable's entry is the one initializing it created.
        if (auto const* current_entry = traversable.session_history().get_the_target_history_entry(*this, traversable.session_history().current_step()))
            return traversable.session_history().entry_descriptor(*current_entry);
        return traversable.session_history().entry_descriptor(*active_session_history_entry());
    };

    // The host takes the navigable's node over once the document it is to display is activated; until then, the page
    // hosting the displayed document keeps it.
    if (host && host == &reporting_page()->client()) {
        // The page holding the container populates the document in a provisional navigable while another page hosts
        // the displayed document.
        if (has_remote_host())
            host->async_begin_hosting_navigable(reporting_page()->id(), id(), current_entry_descriptor(), traversable.system_visibility_state());
        return *reporting_page();
    }
    if (host && has_remote_host() && host == &remote_host().client())
        return remote_host();

    // A process holds one page per tab, with the tab's whole graph: the process displaying the tab hosts a document
    // in the view's page, another process in the page it has for the tab, or in a page created for it.
    Web::PageId page_id;
    if (host && host->page_id_for_traversable(traversable).has_value()) {
        page_id = *host->page_id_for_traversable(traversable);
        host->async_begin_hosting_navigable(page_id, id(), current_entry_descriptor(), traversable.system_visibility_state());
    } else if (host) {
        page_id = Application::the().allocate_page_id();
        host->async_create_embedded_page(page_id, traversable.remote_navigable_graph(), id(), current_entry_descriptor(), traversable.system_visibility_state());
        host->register_embedded_page(page_id, traversable);
        traversable.represent_group_in(*host);
    } else {
        auto process = TRY(Application::the().launch_child_frame_web_content_process(reporting_page()->client().is_private(), traversable.remote_navigable_graph(), id(), current_entry_descriptor(), traversable.system_visibility_state()));
        host = move(process.client);
        page_id = process.page_id;
        host->register_embedded_page(page_id, traversable);
        traversable.represent_group_in(*host);
    }

    auto& page = *host->page(page_id);
    if (auto view = traversable.view(); view.has_value())
        view->prepare_page_for_navigable(page);
    return page;
}

ErrorOr<CanonicalNavigable::PlacedDocument> CanonicalNavigable::place_document(CanonicalDocumentState& state, NavigationLoader::DocumentToPlace const& to_place, WebContentPage& population_page)
{
    NonnullRefPtr document_state = state;
    auto document_id = Application::the().allocate_ui_process_cross_process_id();
    auto active_host = active_document().host();

    // AD-HOC: The spec sets a reused window's associated Document to the new document as it is created, after which
    //         the browsing context's active document is no longer the initial about:blank, and no other document can
    //         reuse that window. Here a document becomes active only once it is activated, so a document populated
    //         for another navigation of this navigable may hold the window already. The document this state held
    //         before is abandoned below, so it does not count.
    auto window_is_taken = false;
    for_each_populated_document_state([&](CanonicalDocumentState const& other_state) {
        if (&other_state != &state && &other_state.populated_document->relevant_global_object() == &active_document().relevant_global_object())
            window_is_taken = true;
    });
    auto initialized = create_and_initialize_a_document(to_place.navigation_params, document_id,
        active_host && active_host->is_open() && !window_is_taken ? ReuseInitialWindow::Yes : ReuseInitialWindow::No);

    // A new process cannot reuse the displayed window, even if the documents' origins permit it.
    if (initialized.initialization.window.has<Web::HTML::ReusedWindow>()) {
        initialized.document->determine_whether_it_is_local_file_content(blob_url_store(), to_place.resource_origin);
        if (process_to_host(*initialized.document, to_place.initiator_origin) != &active_host->client())
            initialized = create_and_initialize_a_document(to_place.navigation_params, document_id, ReuseInitialWindow::No);
    }

    auto document = move(initialized.document);
    populate_document(document_state, document, to_place.resource_origin);

    // The population page hosts a child navigable's error document.
    NonnullRefPtr<WebContentPage> host = population_page;
    if (!to_place.is_navigation_error || is_top_level_traversable()) {
        auto host_or_error = obtain_page_to_host(*document, to_place.initiator_origin);
        if (host_or_error.is_error()) {
            abandon_populated_document(document_state, *document);
            return host_or_error.release_error();
        }
        host = host_or_error.release_value();

        // Obtaining the page can replace the tab's process, whose change callbacks can abandon the document.
        if (document_state->populated_document != document)
            return Error::from_string_literal("The populated document was abandoned");
    }

    // The host takes the navigable over when the document is activated, after the displayed document is unloaded.
    place_populated_document(*document, *host);
    return PlacedDocument { move(host), move(document), move(initialized.initialization) };
}

RefPtr<CanonicalDocument> CanonicalNavigable::document_with_id(Web::HTML::CrossProcessId id) const
{
    if (active_document().id() == id)
        return active_document();
    RefPtr<CanonicalDocument> document;
    for_each_populated_document_state([&](CanonicalDocumentState const& document_state) {
        if (document_state.populated_document->id() == id)
            document = document_state.populated_document;
    });
    return document;
}

RefPtr<CanonicalDocument> CanonicalNavigable::document_to_commit() const
{
    if (m_document_state_populated_by_history_job)
        return m_document_state_populated_by_history_job->populated_document;
    auto navigation = navigation_being_finalized();
    if (!navigation)
        navigation = uncommitted_navigation();
    if (!navigation || !navigation->history_entry)
        return nullptr;
    return navigation->history_entry->document_state->populated_document;
}

// A document state that is not a navigation's is a history job's, which the navigable holds while the job runs.
void CanonicalNavigable::populate_document(NonnullRefPtr<CanonicalDocumentState> document_state, NonnullRefPtr<CanonicalDocument> document, Optional<URL::Origin const&> resource_origin)
{
    document->determine_whether_it_is_local_file_content(blob_url_store(), resource_origin.value_or(document->origin()));
    if (document->is_local_file_content())
        document_state->held_local_file_content = true;
    if (auto const& extension_uuid = document->extension_uuid(); extension_uuid.has_value())
        document_state->held_extension_uuid = *extension_uuid;
    abandon_populated_document(document_state);
    auto is_for_navigation = any_of(m_navigations, [&](auto const& navigation) {
        return navigation->history_entry && navigation->history_entry->document_state == document_state;
    });
    if (!is_for_navigation) {
        if (m_document_state_populated_by_history_job)
            abandon_populated_document(m_document_state_populated_by_history_job.release_nonnull());
        m_document_state_populated_by_history_job = document_state;
    }
    document_state->populated_document = move(document);
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate-to-a-javascript:-url
// NB: newDocument's URL is the active document's. The checks below keep its local file and WebUI capabilities
//     within those of the active document, whose process supplies the new document's contents.
void CanonicalNavigable::populate_document_for_javascript_url(CanonicalNavigation& navigation, NonnullRefPtr<CanonicalSessionHistoryEntry> history_entry, NonnullRefPtr<CanonicalDocument> document)
{
    document->determine_whether_it_is_local_file_content(blob_url_store(), document->origin());
    if (document->is_local_file_content() && !active_document().is_local_file_content())
        return;
    if (document->web_ui_host().has_value() && document->web_ui_host() != active_document().web_ui_host())
        return;
    if (document->extension_uuid().has_value() && document->extension_uuid() != active_document().extension_uuid())
        return;
    navigation.history_entry = move(history_entry);
    populate_document(navigation.history_entry->document_state, move(document));
}

void CanonicalNavigable::abandon_populated_document(NonnullRefPtr<CanonicalDocumentState> document_state, CanonicalDocument const& document)
{
    if (document_state->populated_document == &document)
        abandon_populated_document(move(document_state));
}

// A page created to host the abandoned document is discarded, unless it hosts another document of the navigable.
void CanonicalNavigable::abandon_populated_document(NonnullRefPtr<CanonicalDocumentState> document_state)
{
    if (m_document_state_populated_by_history_job == document_state)
        m_document_state_populated_by_history_job = nullptr;
    if (!document_state->populated_document)
        return;
    auto document = document_state->populated_document.release_nonnull();
    document->set_page_cover_hold(nullptr);
    // NB: The scripts of a document that was about to be committed may have opened ports already.
    if (!m_active_session_history_entry || m_active_session_history_entry->document_state->document != document.ptr())
        extension_document_did_go_away(*document);
    RefPtr<WebContentPage> host = document->host();
    if (!host || top_level_traversable().hosts(*this, *host) || pending_host_matches(*host))
        return;
    host->async_discard_provisional_navigable(id());
    top_level_traversable().end_history_jobs(*this, document.ptr());
    top_level_traversable().release_page_if_unused(host.release_nonnull());
}

void CanonicalNavigable::place_populated_document(CanonicalDocument& document, WebContentPage& page)
{
    document.set_host(page);
    // A provisional host snapshots its container before population. Refresh it before giving that host a viewport.
    if (m_container.has_value())
        page.async_update_local_root_container_state(id(), m_container->replicated_state());
    if (auto* bidi = WebDriverBiDi::the())
        bidi->push_session_state_for_client(page.client());
    send_viewport_to_host();
}

bool CanonicalNavigable::pending_host_matches(WebContentPage const& page) const
{
    bool matches = false;
    for_each_pending_host([&](WebContentPage const& host) {
        if (&host == &page)
            matches = true;
    });
    return matches;
}

void CanonicalNavigable::discard_pending_host()
{
    Vector<NonnullRefPtr<CanonicalDocumentState>> document_states;
    for_each_populated_document_state([&](CanonicalDocumentState& document_state) {
        document_states.append(document_state);
    });
    for (auto& document_state : document_states)
        abandon_populated_document(move(document_state));
}

void CanonicalNavigable::discard_pending_host(WebContentPage const& page)
{
    if (page.hosts_active_document_of(*this))
        return;
    Vector<NonnullRefPtr<CanonicalDocumentState>> document_states;
    for_each_populated_document_state([&](CanonicalDocumentState& document_state) {
        if (document_state.populated_document->host() == &page)
            document_states.append(document_state);
    });
    for (auto& document_state : document_states)
        abandon_populated_document(move(document_state));
}

void CanonicalNavigable::set_stats_displayed(bool displayed)
{
    if (exchange(m_stats_displayed, displayed) != displayed)
        send_stats_displayed_to_hosts();
}

void CanonicalNavigable::send_stats_displayed_to_hosts() const
{
    // An embedding change also changes the eligibility of hosted descendants.
    RefPtr<WebContentPage> host = has_remote_host() ? &remote_host() : nullptr;
    if (host)
        send_stats_displayed_to(*host);
    for_each_pending_host([&](WebContentPage& pending_host) {
        if (&pending_host != host.ptr())
            send_stats_displayed_to(pending_host);
    });
    for (auto const& child : children())
        child->send_stats_displayed_to_hosts();
}

void CanonicalNavigable::send_stats_displayed_to(WebContentPage& host) const
{
    bool displayed = true;
    for (auto const* ancestor = this; ancestor->parent(); ancestor = ancestor->parent())
        displayed &= ancestor->m_stats_displayed;
    host.async_set_rendering_stats_displayed(id(), displayed);
}

void CanonicalNavigable::set_viewport(Web::DevicePixelRect viewport_rect, Web::DevicePixelRect viewport_intersection, double device_pixel_ratio)
{
    m_viewport_rect = viewport_rect;
    m_viewport_intersection = viewport_intersection;
    m_device_pixel_ratio = device_pixel_ratio;
    send_viewport_to_host();
}

void CanonicalNavigable::send_viewport_to_host() const
{
    if (!m_viewport_rect.has_value())
        return;
    RefPtr<WebContentPage> remote_host = has_remote_host() ? &this->remote_host() : nullptr;
    if (remote_host)
        send_viewport_to(*remote_host);
    for_each_pending_host([&](WebContentPage& host) {
        if (&host != remote_host.ptr())
            send_viewport_to(host);
    });
}

void CanonicalNavigable::send_viewport_to(WebContentPage& host) const
{
    host.async_set_hosted_root_viewport(id(), m_viewport_rect->size(), m_viewport_intersection, m_device_pixel_ratio);
    if (Core::StatsLog::the())
        send_stats_displayed_to(host);
}

void CanonicalNavigable::set_hosted_state(Web::HTML::HostedNavigableState state)
{
    m_document_blob_url = BlobURLHandle::for_url(blob_url_store(), active_document_url());
    m_hosted_state = move(state);
}

// The lost document neither paints into its container, nor sizes it, nor delays its load event.
void CanonicalNavigable::did_lose_active_document()
{
    active_document().set_host(nullptr);
    if (!m_hosted_state.has_value())
        return;
    m_hosted_state->compositor_context_id = {};
    m_hosted_state->delays_the_load_event_of_its_container = false;
    m_hosted_state->natural_size_of_active_document = {};
}

void CanonicalNavigable::update_container_state(Web::HTML::ReplicatedContainerState reported_state)
{
    m_container = CanonicalNavigableContainer::create(m_container->node_document, move(reported_state));
    auto state = m_container->replicated_state();
    RefPtr<WebContentPage> active_host = has_remote_host() ? &remote_host() : nullptr;
    if (active_host)
        active_host->async_update_local_root_container_state(id(), state);
    // Viewport updates also reach provisional hosts. Keep their container snapshot current before they activate.
    for_each_pending_host([&](WebContentPage& host) {
        if (&host != active_host.ptr())
            host.async_update_local_root_container_state(id(), state);
    });
    send_replicated_state();
}

void CanonicalNavigable::update_hosted_state(Web::HTML::HostedNavigableState state)
{
    set_hosted_state(move(state));
    send_replicated_state();
    if (is_top_level_traversable()) {
        if (auto view = top_level_traversable().view(); view.has_value())
            view->notify_content_blocking_changed();
    }
}

Optional<Web::HTML::ReplicatedNavigableState> CanonicalNavigable::replicated_state() const
{
    if (!m_hosted_state.has_value())
        return {};
    auto const& hosted_state = *m_hosted_state;
    auto const& traversable = top_level_traversable();
    auto& browsing_context = active_browsing_context();

    // The opener browsing context is replicated as the navigable it is active in.
    auto opener_browsing_context = browsing_context.opener_browsing_context();
    Optional<Web::HTML::CrossProcessId> opener_navigable_id;
    if (opener_browsing_context) {
        if (auto const* opener = CanonicalTraversable::navigable_with_active_browsing_context(*opener_browsing_context))
            opener_navigable_id = opener->id();
    }

    // So is the one permitted sandboxed navigator.
    Optional<Web::HTML::CrossProcessId> one_permitted_sandboxed_navigator_navigable_id;
    if (auto const* navigator_browsing_context = browsing_context.the_one_permitted_sandboxed_navigator()) {
        if (auto const* navigator = CanonicalTraversable::navigable_with_active_browsing_context(*navigator_browsing_context))
            one_permitted_sandboxed_navigator_navigable_id = navigator->id();
    }

    Optional<u64> browsing_context_group_id;
    if (auto group = traversable.active_browsing_context().group())
        browsing_context_group_id = group->id();

    return Web::HTML::ReplicatedNavigableState {
        .target_name = target_name(),
        .active_document_url = active_document_url(),
        .active_document_origin = active_document().origin(),
        .active_document_sandboxing_flag_set = active_document().active_sandboxing_flag_set(),
        .active_document_is_fully_active = hosted_state.active_document_is_fully_active,
        .active_window_has_sticky_activation = active_document().relevant_global_object().has_sticky_activation(),
        .top_level_creation_url = active_document().relevant_global_object().relevant_settings_object().top_level_creation_url().value(),
        .top_level_origin = traversable.active_document().origin(),
        .top_level_is_created_by_web_content = traversable.is_created_by_web_content(),
        .top_level_session_history_entry_count = traversable.session_history().size(),
        .has_cross_site_ancestor = active_document().relevant_global_object().relevant_settings_object().has_cross_site_ancestor(),
        .browsing_context_group_id = browsing_context_group_id,
        .opener_policy = active_document().opener_policy(),
        .active_browsing_context_is_auxiliary = browsing_context.is_auxiliary(),
        .opener_navigable_id = opener_navigable_id,
        .one_permitted_sandboxed_navigator_navigable_id = one_permitted_sandboxed_navigator_navigable_id,
        .active_document_is_completely_loaded = active_document().is_completely_loaded(),
        .is_closing = hosted_state.is_closing,
        .container = m_container.has_value() ? m_container->replicated_state() : Web::HTML::ReplicatedContainerState {},
        .delays_the_load_event_of_its_container = hosted_state.delays_the_load_event_of_its_container,
        .compositor_context_id = hosted_state.compositor_context_id,
        .natural_size_of_active_document = hosted_state.natural_size_of_active_document,
    };
}

void CanonicalNavigable::give_sticky_activation_to_window_of(CanonicalDocument const& document) const
{
    auto& window = document.relevant_global_object();
    if (window.has_sticky_activation())
        return;
    window.set_has_sticky_activation(true);

    // Documents in other processes read the sticky activation of the active document's window from the replicated
    // state.
    if (&active_document() == &document)
        send_replicated_state();
}

void CanonicalNavigable::send_replicated_state() const
{
    CompositorContextNesting::frame_may_have_moved(*this);
    auto state = replicated_state();
    if (!state.has_value())
        return;
    top_level_traversable().for_each_page_representing(*this, [&](WebContentPage& page) {
        page.async_update_remote_navigable(id(), *state);
    });
}

// The process hosting the active document sets and disowns its browsing context's opener browsing context, which it
// reports as the navigable that browsing context is active in.
void CanonicalNavigable::did_set_opener_browsing_context(Optional<Web::HTML::CrossProcessId> opener_navigable_id)
{
    RefPtr<CanonicalBrowsingContext> opener_browsing_context;
    if (opener_navigable_id.has_value()) {
        if (auto* opener_traversable = CanonicalTraversable::traversable_containing(*opener_navigable_id)) {
            if (auto opener = opener_traversable->find(*opener_navigable_id); opener.has_value()) {
                // window.open() only finds navigables in the group of the source document's top-level browsing
                // context, so the opener it sets is one of the group's.
                auto group = top_level_traversable().active_browsing_context().group();
                if (!group || opener_traversable->active_browsing_context().group() != group)
                    return;
                opener_browsing_context = opener->active_browsing_context();
            }
        }
    }
    active_browsing_context().set_opener_browsing_context(opener_browsing_context);

    auto& traversable = top_level_traversable();
    Vector<NonnullRefPtr<WebContentClient>> clients;
    traversable.for_each_hosting_page([&](WebContentPage& page) {
        if (!any_of(clients, [&](auto const& client) { return client.ptr() == &page.client(); }))
            clients.append(page.client());
    });

    // Every process holding part of the tab holds the tab of a new opener before it hears of it.
    if (opener_browsing_context) {
        for (auto& client : clients)
            traversable.represent_group_in(client);
    }

    send_replicated_state();

    // A process can stop needing the tab of the previous opener.
    for (auto& client : clients)
        client->release_unneeded_representing_pages();
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#script-closable
bool CanonicalNavigable::is_script_closable() const
{
    // A navigable is script-closable if it is a top-level traversable, and any of the following are true:
    // - its is created by web content is true; or
    // - its session history entries's size is 1.
    if (!is_top_level_traversable())
        return false;

    // AD-HOC: Script cannot close the background page of a WebExtension.
    auto const& traversable = top_level_traversable();
    if (auto view = traversable.view(); view.has_value() && view->is_extension_background_page())
        return false;
    // AD-HOC: Script of an extension's popup can close it, however far the popup navigated.
    if (auto view = traversable.view(); view.has_value() && (view->is_extension_popup() || view->extension_sidebar_window().has_value()))
        return true;
    return traversable.is_created_by_web_content()
        || traversable.session_history().size() == 1;
}

// NB: A document that document.open() replaced the contents of loads again, which extensions do not see as a load. The
//     initial about:blank document of a new browsing context is completely loaded as it is created, before extensions
//     can be told, so what they were told of is kept apart from that. As no navigation committed it, extensions are
//     told of all of its load at once.
static void tell_extensions_of_completion(CanonicalNavigable const& navigable, CanonicalDocument& document)
{
    if (document.extensions_were_told_of_completion())
        return;
    document.set_extensions_were_told_of_completion();
    // NB: The initial about:blank document of a frame loads only when document.open() replaced its contents, which
    //     extensions do not see as a load, but they are told of the URL that document.open() gave it.
    if (!document.is_initial_about_blank() || navigable.is_top_level_traversable()) {
        if (document.is_initial_about_blank() && !document.has_dispatched_dom_content_loaded()) {
            document.set_has_dispatched_dom_content_loaded();
            ExtensionWebNavigation::initial_about_blank_did_complete(navigable);
        } else {
            ExtensionWebNavigation::active_document_did_complete(navigable);
        }
    }
    for (auto const& update : document.take_url_updates_before_completion())
        ExtensionWebNavigation::navigation_did_commit(navigable, update.url, update.is_fragment ? ExtensionWebNavigation::Commit::Fragment : ExtensionWebNavigation::Commit::URLAndHistoryUpdate, { .url = update.url });
}

void CanonicalNavigable::document_completely_finished_loading(CanonicalDocument& document)
{
    document.set_completely_loaded();
    if (&document != &active_document())
        return;
    send_replicated_state();
    send_completely_finished_loading_to_container();
    tell_extensions_of_completion(*this, document);
}

static void tell_extensions_of_dom_content_loaded(CanonicalNavigable const& navigable)
{
    ExtensionWebNavigation::active_document_did_dispatch_dom_content_loaded(navigable);
    if (!navigable.is_top_level_traversable())
        return;
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (auto* background_page = extension->background_page())
            background_page->top_level_document_did_dispatch_dom_content_loaded(navigable);
    }
}

void CanonicalNavigable::document_did_dispatch_dom_content_loaded(CanonicalDocument& document)
{
    // NB: A document that document.open() replaced the contents of fires DOMContentLoaded again, which extensions are
    //     told of only once.
    // NB: Extensions are told of all the load of an initial about:blank document once it completes.
    if (document.has_dispatched_dom_content_loaded() || document.is_initial_about_blank())
        return;
    document.set_has_dispatched_dom_content_loaded();
    if (&document != &active_document())
        return;
    tell_extensions_of_dom_content_loaded(*this);
}

void CanonicalNavigable::send_completely_finished_loading_to_container() const
{
    top_level_traversable().for_each_page_representing(*this, [&](WebContentPage& page) {
        page.async_content_navigable_completely_finished_loading(id());
    });
}

bool CanonicalNavigable::current_session_history_entry_is(CanonicalSessionHistoryEntry const& entry) const
{
    return m_current_session_history_entry == &entry;
}

bool CanonicalNavigable::active_document_is(CanonicalSessionHistoryEntry const& entry) const
{
    return m_active_session_history_entry && entry.document_state->document == &active_document();
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#create-navigation-params-by-fetching
// NB: The fields of entry that populating its document changed, as the UI process's population request has them.
//     A new document state replaces entry's, as in step 19, and takes its populated document. Entries that share the
//     replaced state keep its document until entry is activated.
void CanonicalNavigable::apply_history_entry_updates(CanonicalSessionHistoryEntry& entry, Web::HTML::HistoryEntryUpdates const& updates)
{
    if (updates.url.has_value())
        entry.url = *updates.url;
    if (updates.replace_fragment_directive)
        entry.directive_state_value = updates.fragment_directive;
    if (updates.clear_classic_history_api_state)
        entry.classic_history_api_state = Web::HTML::storage_serialization_record_for_null();
    if (updates.replacement_document_state.has_value() && entry.document_state->id != updates.replacement_document_state->id) {
        auto document_state = CanonicalDocumentState::create_from_descriptor(*updates.replacement_document_state);
        document_state->populated_document = exchange(entry.document_state->populated_document, {});
        if (document_state->populated_document) {
            document_state->held_local_file_content = document_state->populated_document->is_local_file_content();
            document_state->held_extension_uuid = document_state->populated_document->extension_uuid();
        }
        if (m_document_state_populated_by_history_job == entry.document_state)
            m_document_state_populated_by_history_job = document_state;
        entry.document_state = move(document_state);
        top_level_traversable().did_replace_document_state_of(entry);
    }
    auto& state = *entry.document_state;
    if (updates.navigation_same_site_status.has_value())
        state.navigation_same_site_status = *updates.navigation_same_site_status;
    if (updates.clear_resource)
        state.resource = Empty {};
    if (updates.ever_populated)
        state.ever_populated = true;
    if (updates.origin.has_value())
        state.origin = updates.origin;
    if (updates.history_policy_container.has_value())
        state.history_policy_container = *updates.history_policy_container;
    if (updates.request_referrer.has_value())
        state.request_referrer = *updates.request_referrer;
    if (updates.clear_navigable_target_name)
        state.navigable_target_name = {};
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#activate-history-entry
// NB: The process hosting newDocument runs the steps that concern the document itself.
void CanonicalNavigable::activate_history_entry(CanonicalSessionHistoryEntry& entry, Web::HTML::HistoryEntryUpdates const& updates, NonnullRefPtr<CanonicalDocument> new_document)
{
    NonnullRefPtr displaced_document_state = m_active_session_history_entry->document_state;
    auto activates_another_document = displaced_document_state->document.ptr() != new_document.ptr();
    RefPtr displaced_document = displaced_document_state->document;

    // AD-HOC: For a reload, entry is already the active entry, which the active document and its URL derive from. So
    //         what populating its document changed, and steps 2 and 3 of afterDocumentPopulated, are applied here, on
    //         activation. See https://github.com/whatwg/html/issues/9869.
    apply_history_entry_updates(entry, updates);

    // 2. Let newDocument be entry's document.
    // NB: The populated document becomes entry's document state's document. A document state only holds its document
    //     while its entry is active, so the displaced state gives its document up, unless it is still entry's.
    entry.document_state->populated_document = nullptr;
    if (m_document_state_populated_by_history_job == entry.document_state)
        m_document_state_populated_by_history_job = nullptr;
    entry.document_state->document = new_document;
    if (displaced_document_state != entry.document_state)
        displaced_document_state->document = nullptr;

    // 4. Set navigable's active session history entry to entry.
    if (activates_another_document && displaced_document)
        displaced_document->set_navigable({}, nullptr);
    set_active_session_history_entry(entry);

    // 5. Make active newDocument.
    if (activates_another_document) {
        if (displaced_document && displaced_document->host())
            ExtensionContentScripts::document_did_go_away(*displaced_document->host(), displaced_document->id());
        new_document->make_active();
    }
}

void CanonicalNavigable::did_commit_navigation(CanonicalSessionHistoryEntry& entry, Web::HTML::HistoryEntryUpdates const& updates, Web::HTML::HostedNavigableState hosted_state, u64 operation_sequence_number, Optional<Utf16String const&> navigation_id, RefPtr<WebContentPage> host, NavigationTransition transition)
{
    // NB: displayedDocument, which the document populated for entry replaces. With none populated, it stays active.
    NonnullRefPtr previous_document = active_document();
    auto previous_url = active_document_url();
    NonnullRefPtr document = previous_document;
    if (auto const& populated_document = entry.document_state->populated_document)
        document = *populated_document;
    else
        VERIFY(active_document_is(entry));

    // The commands WebDriver has waiting in the page that hosted the displaced document follow the navigable to the
    // page hosting the activated one.
    if (document != previous_document && host && host != previous_document->host())
        hand_pending_webdriver_commands_to(*host);

    RefPtr<WebContentPage> previous_display_page;
    if (is_top_level_traversable())
        previous_display_page = top_level_traversable().display_page();

    activate_history_entry(entry, updates, document);

    if (document != previous_document) {
        if (!document->host())
            document->set_host(host);
        // NB: A browsing context group switch discarded the previous document's browsing context. It is removed from
        //     its group once the switch is committed, as the navigation can be canceled until then.
        if (is_top_level_traversable() && &document->browsing_context() != &previous_document->browsing_context()) {
            previous_document->browsing_context().remove();
            top_level_traversable().did_switch_browsing_context_group();
        }
    }
    // The tab is displayed by the page hosting its document.
    if (is_top_level_traversable()) {
        auto& traversable = top_level_traversable();
        if (document->host())
            traversable.did_activate_document_in({}, *document->host());
        if (auto view = traversable.view(); view.has_value() && traversable.display_page() != previous_display_page)
            view->did_change_display_page({}, previous_display_page);
    }
    update_hosted_state(move(hosted_state));
    if (document != previous_document && document->is_completely_loaded())
        send_completely_finished_loading_to_container();

    // NB: A document can load before it becomes active, so the events of its load follow that of its navigation.
    auto commit = document != previous_document ? ExtensionWebNavigation::Commit::NewDocument : ExtensionWebNavigation::Commit::Traversal;
    ExtensionWebNavigation::navigation_did_commit(*this, previous_url, commit, { .navigation_type = transition.type, .loader = transition.loader.ptr() });
    if (document != previous_document && document->has_dispatched_dom_content_loaded())
        tell_extensions_of_dom_content_loaded(*this);
    if (document != previous_document && document->is_completely_loaded())
        tell_extensions_of_completion(*this, *document);

    // NB: What extensions set their toolbar buttons to show for a tab lasts until it shows another document.
    if (document != previous_document && is_top_level_traversable()) {
        if (auto view = top_level_traversable().view(); view.has_value())
            ExtensionActions::tab_did_change_document(view->view_id());
    }

    // The displaced document is gone, and its child navigables with it. When another page hosts the activated
    // document, the page that hosted the displaced one holds the navigable remotely from now on.
    if (document != previous_document) {
        // A discarded evaluation task cannot report back from the displaced document.
        Vector<NonnullRefPtr<CanonicalNavigation>> discarded_evaluations;
        for (auto const& navigation : m_navigations) {
            auto* evaluation = navigation->state.get_pointer<CanonicalNavigation::EvaluatingJavaScriptURL>();
            if (evaluation && evaluation->target.document_id == previous_document->id())
                discarded_evaluations.append(navigation);
        }
        for (auto const& navigation : discarded_evaluations) {
            if (host && host == previous_document->host() && host->is_open())
                host->async_navigation_ended(id(), navigation->navigation_id);
            cancel_uncommitted_navigation(*navigation);
        }

        extension_document_did_go_away(*previous_document);
        web_navigation_document_did_go_away(*previous_document);
        ExtensionWebRequests::documents_may_have_gone_away();
        display_capture_document_did_go_away(*previous_document);
        auto& traversable = top_level_traversable();
        auto previous_host = previous_document->host();
        traversable.remove_child_navigables_of(*this, *previous_document);
        if (previous_host && previous_host != document->host() && previous_host->is_open())
            traversable.stop_hosting_in_page(*this, *previous_host);
        // The Picture-in-Picture window of the displaced document, or of a document it embedded, closes with it.
        PictureInPictureManager::the().active_documents_did_change();
        // Whether a process may capture audio depends on the documents it hosts.
        for (auto const& page : { previous_host, document->host() }) {
            if (page && page->is_open())
                page->client().update_capture_permissions();
        }
    }

    // A navigation admitted after the operation, such as one admitted during a same-document traversal, is newer than it.
    auto ongoing_navigation_id = this->ongoing_navigation_id();
    auto ongoing_navigation = ongoing_navigation_id.has_value() ? navigation_with_id(*ongoing_navigation_id) : nullptr;
    auto commits_ongoing_navigation = !ongoing_navigation
        || (navigation_id.has_value()
                ? *navigation_id == ongoing_navigation->navigation_id
                : ongoing_navigation->sequence_number < operation_sequence_number);

    // A navigation can commit while a newer navigation is already in flight. In that case update the replicated
    // state for the committed document, and leave the newer navigation alone.
    if (!commits_ongoing_navigation)
        return;

    // The activated document's load becomes the navigable's tracked load. A same-document activation leaves the active
    // document's load in place.
    if (document != previous_document) {
        Optional<Utf16String> load_navigation_id;
        if (navigation_id.has_value())
            load_navigation_id = *navigation_id;
        else if (ongoing_navigation)
            load_navigation_id = ongoing_navigation->navigation_id;
        m_active_document_load = ActiveDocumentLoad { .navigation_id = move(load_navigation_id) };
    }

    clear_ongoing_navigation();
}

Optional<Utf16String const&> CanonicalNavigable::ongoing_navigation_id() const
{
    if (auto const* navigation_id = m_ongoing_navigation.get_pointer<Utf16String>())
        return *navigation_id;
    return {};
}

RefPtr<CanonicalNavigation> CanonicalNavigable::navigation_with_id(Utf16String const& navigation_id) const
{
    for (auto const& navigation : m_navigations) {
        if (navigation->navigation_id == navigation_id)
            return navigation;
    }
    return nullptr;
}

RefPtr<CanonicalNavigation> CanonicalNavigable::uncommitted_navigation() const
{
    auto navigation_id = ongoing_navigation_id();
    if (!navigation_id.has_value())
        return nullptr;
    auto navigation = navigation_with_id(*navigation_id);
    return navigation && !navigation->is_finalizing() ? navigation : nullptr;
}

RefPtr<CanonicalNavigation> CanonicalNavigable::navigation_being_finalized() const
{
    for (size_t i = m_navigations.size(); i > 0; --i) {
        if (m_navigations[i - 1]->is_finalizing())
            return m_navigations[i - 1];
    }
    return nullptr;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#set-the-ongoing-navigation
// NB: The steps of a navigation the ongoing navigation no longer names end.
void CanonicalNavigable::set_the_ongoing_navigation(OngoingNavigation value)
{
    // NB: Whatever the ongoing navigation becomes, the navigation start the pending blob URL handle covers has been
    //     announced, and its navigation holds a handle of its own, or is not coming.
    m_pending_navigation_blob_url = {};

    // 1. If navigable's ongoing navigation is equal to newValue, then return.
    if (m_ongoing_navigation == value)
        return;

    // 2. Inform the navigation API about aborting navigation given navigable.
    // NB: The page holding navigable does this as it sets its own ongoing navigation.

    auto superseded_navigation = uncommitted_navigation();

    // 3. Set navigable's ongoing navigation to newValue.
    m_ongoing_navigation = move(value);
    notify_view_of_ongoing_navigation();
    top_level_traversable().ongoing_navigation_changed(*this);

    if (superseded_navigation && superseded_navigation->ends_when_superseded())
        cancel_uncommitted_navigation(*superseded_navigation);
}

void CanonicalNavigable::set_ongoing_navigation(CanonicalNavigation::Start navigation)
{
    if (auto* log = Core::StatsLog::the(); log && is_top_level_traversable()) {
        JsonObject data;
        data.set("navigable_id"sv, MUST(String::formatted("{}", id())));
        data.set("navigation_id"sv, navigation.navigation_id.to_utf8());
        data.set("url"sv, navigation.url.serialize());
        log->event("navigation_start"sv, move(data));
    }

    // NB: Taken before the handle covering this navigation's start is dropped below, so that a revoked entry is not
    //     let go of in between.
    auto blob_url = BlobURLHandle::for_url(blob_url_store(), navigation.url);

    ExtensionWebNavigation::navigation_did_start(*this, navigation.url);

    auto navigation_id = navigation.navigation_id;
    auto ongoing_navigation = CanonicalNavigation::create(move(navigation));
    ongoing_navigation->blob_url = move(blob_url);
    m_navigations.append(move(ongoing_navigation));
    set_the_ongoing_navigation(move(navigation_id));

    // NB: An admitted navigation supersedes a pending BiDi reload. Late events from an older navigation do not.
    if (auto* bidi = WebDriverBiDi::the())
        bidi->navigation_superseded_reload(*this);
}

// Navigate, step 22, in the page hosting navigable's active document.
Web::HTML::JavaScriptURLTarget CanonicalNavigable::begin_evaluating_javascript_url(URL::URL const& url, Utf16String const& navigation_id, WebContentPage& host, Web::HTML::TargetSnapshotParams target_snapshot_params)
{
    Web::HTML::JavaScriptURLTarget target {
        .document_id = active_document().id(),
        .target_snapshot_params = target_snapshot_params,
    };
    set_ongoing_navigation({
        .url = url,
        .navigation_id = navigation_id,
        .sequence_number = top_level_traversable().next_sequence_number(),
        .state = CanonicalNavigation::EvaluatingJavaScriptURL { target },
        .page = host,
    });
    if (is_top_level_traversable() && host.displays_tab())
        host.begin_top_level_load(url);
    return target;
}

void CanonicalNavigable::set_ongoing_navigation_to_traversal(Web::HTML::CrossProcessId operation_id)
{
    set_the_ongoing_navigation(OngoingTraversal { operation_id });
}

void CanonicalNavigable::clear_ongoing_navigation_traversal(Web::HTML::CrossProcessId operation_id)
{
    if (auto const* traversal = m_ongoing_navigation.get_pointer<OngoingTraversal>(); traversal && traversal->operation_id == operation_id) {
        m_ongoing_navigation = Empty {};
        notify_view_of_ongoing_navigation();
    }
}

void CanonicalNavigable::notify_view_of_ongoing_navigation() const
{
    if (!is_top_level_traversable())
        return;
    if (auto view = top_level_traversable().view(); view.has_value())
        view->did_change_ongoing_navigation({});
}

void CanonicalNavigable::clear_ongoing_navigation()
{
    set_the_ongoing_navigation(Empty {});
}

void CanonicalNavigable::end_navigation(CanonicalNavigation& navigation)
{
    if (auto navigation_id = ongoing_navigation_id(); navigation_id.has_value() && *navigation_id == navigation.navigation_id) {
        m_ongoing_navigation = Empty {};
        notify_view_of_ongoing_navigation();
    }
    auto index = m_navigations.find_first_index_if([&](auto const& candidate) { return candidate.ptr() == &navigation; });
    VERIFY(index.has_value());
    auto ended_navigation = m_navigations.take(*index);

    if (navigation.is_finalizing()) {
        Core::deferred_invoke([weak_this = make_weak_ptr()] {
            if (weak_this)
                weak_this->continue_navigation_waiting_for_worker();
        });
    }

    // The page that started the navigation holds it until it is told to continue it, or that it creates no document.
    auto holding_page = navigation.worker();
    if (auto const* waiting = navigation.state.get_pointer<CanonicalNavigation::WaitingForWorker>())
        holding_page = waiting->holding_page;
    if (holding_page && holding_page->is_open())
        holding_page->async_navigation_ended(id(), navigation.navigation_id);
    if (auto* populating = navigation.state.get_pointer<CanonicalNavigation::Populating>())
        populating->loader->cancel();

    // The document populated for an ended navigation is not going to be activated.
    if (navigation.history_entry)
        abandon_populated_document(navigation.history_entry->document_state);
}

BlobURLStore* CanonicalNavigable::blob_url_store() const
{
    auto view = top_level_traversable().view();
    return view.has_value() ? view->session().blob_url_store.ptr() : nullptr;
}

void CanonicalNavigable::retain_blob_url_token(URL::BlobURLEntry::Token token)
{
    if (auto* store = blob_url_store())
        m_pending_navigation_blob_url = BlobURLHandle { *store, token };
}

void CanonicalNavigable::cancel_navigation_for_client(WebContentClient& client)
{
    auto is_page_of_client = [&](RefPtr<WebContentPage> const& page) {
        return page && &page->client() == &client;
    };
    Vector<NonnullRefPtr<CanonicalNavigation>> canceled_navigations;
    for (auto const& navigation : m_navigations) {
        if (!navigation->is_finalizing() && (is_page_of_client(navigation->worker()) || is_page_of_client(navigation->host())))
            canceled_navigations.append(navigation);
    }
    for (auto const& navigation : canceled_navigations)
        cancel_uncommitted_navigation(*navigation);
}

// The history operation finalizing a navigation is over.
void CanonicalNavigable::did_finish_finalizing_navigation(Utf16String const& navigation_id)
{
    auto navigation = navigation_with_id(navigation_id);
    if (!navigation || !navigation->is_finalizing())
        return;
    end_navigation(*navigation);
}

void CanonicalNavigable::begin_handoff(Web::HTML::CrossProcessId operation_id)
{
    // NB: Navigations still waiting on a handoff that is over wait on this one, behind no others.
    Vector<WaitingNavigation> waiting_navigations;
    if (m_handoff.has_value()) {
        VERIFY(m_handoff->is_over);
        waiting_navigations = move(m_handoff->waiting_navigations);
    }
    m_handoff = Handoff { .operation_id = operation_id, .is_over = false, .waiting_navigations = move(waiting_navigations) };
}

// The history job handing the navigable over ended, just before the page it was handed to activates its document, if
// it does. The waiting navigations continue in arrival order, behind any arriving until then, once that is handled.
void CanonicalNavigable::end_handoff(Web::HTML::CrossProcessId operation_id)
{
    if (!m_handoff.has_value() || m_handoff->operation_id != operation_id || m_handoff->is_over)
        return;
    m_handoff->is_over = true;

    Core::deferred_invoke([weak_this = make_weak_ptr(), operation_id] {
        if (!weak_this || !weak_this->m_handoff.has_value() || weak_this->m_handoff->operation_id != operation_id)
            return;
        auto handoff = weak_this->m_handoff.release_value();
        weak_this->continue_navigation_waiting_for_worker();
        for (auto& waiting : handoff.waiting_navigations) {
            if (!weak_this)
                return;
            weak_this->begin_navigation(move(waiting.navigation), move(waiting.initiator));
        }
        if (weak_this)
            weak_this->top_level_traversable().run_webdriver_commands_waiting_for_a_document();
    });
}

void CanonicalNavigable::cancel_navigations_waiting_for_handoff()
{
    if (auto navigation = uncommitted_navigation(); navigation && navigation->state.has<CanonicalNavigation::WaitingForWorker>())
        cancel_uncommitted_navigation(*navigation);
    if (!m_handoff.has_value())
        return;
    auto waiting_navigations = move(m_handoff->waiting_navigations);
    auto* webdriver_bidi = WebDriverBiDi::the();
    if (!webdriver_bidi)
        return;
    for (auto const& waiting : waiting_navigations)
        webdriver_bidi->navigation_failed(*this, { .id = waiting.navigation.navigation_id, .status = WebDriverBiDi::NavigationStatusType::Canceled, .url = waiting.navigation.url });
}

void CanonicalNavigable::cancel_uncommitted_navigation(CanonicalNavigation& navigation)
{
    VERIFY(!navigation.is_finalizing());

    // AD-HOC: A navigation canceled before its document is populated is reported as failed, as navigate's own exits are.
    auto loader = navigation.loader();
    auto* webdriver_bidi = WebDriverBiDi::the();
    if (webdriver_bidi && !(loader && loader->has_reported_navigation_failed()))
        webdriver_bidi->navigation_failed(*this, { .id = navigation.navigation_id, .status = WebDriverBiDi::NavigationStatusType::Canceled, .url = navigation.url });
    ExtensionWebNavigation::navigation_did_fail(*this, navigation.url);
    end_navigation(navigation);
}

void CanonicalNavigable::did_cancel_navigation(Utf16String navigation_id, Optional<Utf16String> tracked_load_id)
{
    auto navigation = navigation_with_id(navigation_id);
    auto canceled_uncommitted_navigation = navigation && !navigation->is_finalizing();
    if (!tracked_load_id.has_value())
        tracked_load_id = tracked_load_navigation_id();
    auto is_tracked_load = tracked_load_id == navigation_id;
    if (canceled_uncommitted_navigation) {
        cancel_uncommitted_navigation(*navigation);
    } else if (is_tracked_load) {
        clear_active_document_load();
    }

    if (!is_tracked_load || !is_top_level_traversable())
        return;
    // A navigation being finalized that is canceled never activates its document, like an uncommitted one.
    if (auto view = top_level_traversable().view(); view.has_value())
        view->did_cancel_loading({}, navigation != nullptr);
}

Optional<Utf16String> CanonicalNavigable::tracked_load_navigation_id() const
{
    if (auto navigation_id = ongoing_navigation_id(); navigation_id.has_value())
        return *navigation_id;
    if (auto navigation = navigation_being_finalized())
        return navigation->navigation_id;
    return m_active_document_load.navigation_id;
}

}
