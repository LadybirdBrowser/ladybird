/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <LibFetch/ContentSecurityPolicy/HTMLIntegration.h>
#include <LibHTTP/ContentDisposition.h>
#include <LibHTTP/HeaderList.h>
#include <LibRequests/Request.h>
#include <LibRequests/RequestClient.h>
#include <LibRequests/RequestControlClient.h>
#include <LibURL/Site.h>
#include <LibWebCommon/ContentSecurityPolicy/PolicyList.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/MIME.h>
#include <LibWebCommon/Fetch/Infrastructure/URL.h>
#include <LibWebCommon/HTML/DocumentLoading.h>
#include <LibWebCommon/HTML/EmbedderPolicy.h>
#include <LibWebCommon/HTML/NavigationParamsDescriptor.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebCommon/HTML/XFrameOptions.h>
#include <LibWebCommon/MimeSniff/Resource.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalBrowsingContextGroup.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalSessionHistoryEntry.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/NavigationLoader.h>
#include <LibWebView/NavigationParamsCreation.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/RequestServerSiteBindings.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebDriverBiDi.h>
#include <LibWebView/WorkerAgentManager.h>

namespace WebView {

// https://html.spec.whatwg.org/multipage/document-lifecycle.html#read-ua-inline
NavigationParams NavigationLoader::create_navigation_params_for_inline_content(URL::URL const& url, Web::HTML::SandboxingFlagSet sandboxing_flags) const
{
    // 1. Let origin be a new opaque origin.
    auto origin = URL::Origin::create_opaque();

    // 2. Let coop be a new opener policy.
    Web::HTML::OpenerPolicy coop;

    // 3. Let coopEnforcementResult be a new opener policy enforcement result with
    //    url: response's URL
    //    origin: origin
    //    opener policy: coop
    // AD-HOC: The URL is the inline content's URL. See https://github.com/whatwg/html/issues/9122.
    Web::HTML::OpenerPolicyEnforcementResult coop_enforcement_result { .url = url, .origin = origin, .opener_policy = coop };

    // 4. Let navigationParams be a new navigation params with
    //    id: navigationId
    //    navigable: navigable
    //    request: null
    //    response: a new response
    //    origin: origin
    //    fetch controller: null
    //    commit early hints: null
    //    COOP enforcement result: coopEnforcementResult
    //    reserved environment: null
    //    policy container: a new policy container
    //    final sandboxing flag set: an empty set
    //    iframe element referrer policy: the empty string
    //    opener policy: coop
    //    navigation timing type: navTimingType
    //    about base URL: null
    //    user involvement: userInvolvement
    // AD-HOC: The response's URL is the inline content's URL. See https://github.com/whatwg/html/issues/9122.
    // AD-HOC: A PDF viewer's final sandboxing flag set is its target's sandboxing flags.
    auto response = Web::Fetch::Infrastructure::Response::create();
    response->set_url_list({ url });
    return {
        .request = {},
        .response = move(response),
        .fetch_timing_info = {},
        .coop_enforcement_result = move(coop_enforcement_result),
        .reserved_environment = {},
        .origin = move(origin),
        .policy_container = Web::HTML::PolicyContainer::create(),
        .final_sandboxing_flag_set = sandboxing_flags,
        .opener_policy = move(coop),
        .about_base_url = {},
    };
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#process-a-navigate-response
NavigationParams* NavigationLoader::document_navigation_params()
{
    auto* fetched_navigation_params = m_result->navigation_params.get_pointer<NavigationParams>();

    // 5.4.1. Set entry's document state's document to the result of creating a document for inline content that
    //        doesn't have a DOM, given navigable, null, navTimingType, and userInvolvement.
    //        The inline content should indicate to the user the sort of error that occurred.
    if (response_creates_navigation_error_document()) {
        if (!m_inline_document_params.has_value())
            m_inline_document_params = create_navigation_params_for_inline_content(URL::about_error(), {});
        return &*m_inline_document_params;
    }

    // 5.5. Handling the response as a download leaves the document null.
    // 5.6. A 204 or 205 skips loading a document.
    if (result().response_handling.has<Web::HTML::NavigationResponseHandledAsADownload>() || result().response_handling.has<Empty>())
        return nullptr;

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#loading-a-document
    // 2. For a supported PDF type, create a document for inline content to display the viewer.
    if (!response_uses_the_pdf_viewer())
        return fetched_navigation_params;

    // AD-HOC: The viewer displays the PDF's final URL and retains the target's sandboxing flags. The inline content
    //         algorithm specifies an empty sandboxing flag set.
    if (!m_inline_document_params.has_value()) {
        auto const& response_url = fetched_navigation_params->response->url().value();
        m_inline_document_params = create_navigation_params_for_inline_content(response_url, m_request.target_snapshot_params.sandboxing_flags);
        // NB: The PDF viewer keeps the fetch timing of the navigation params.
        m_inline_document_params->fetch_timing_info = fetched_navigation_params->fetch_timing_info;
    }
    return &*m_inline_document_params;
}

bool NavigationLoader::response_creates_navigation_error_document() const
{
    return m_navigation_error.has_value() || result().navigation_params.has<Web::HTML::NavigationParamsNullOrError>();
}

bool NavigationLoader::response_uses_the_pdf_viewer() const
{
    auto const* handling = result().response_handling.get_pointer<Web::HTML::NavigationResponseLoadsADocument>();
    return handling && handling->algorithm == Web::HTML::DocumentLoadingAlgorithm::PDF;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#attempt-to-populate-the-history-entry's-document
// NB: The UI process decides what the response creates before it chooses the process that creates it.
Variant<Web::HTML::NavigationResponseHandling, NavigationLoader::ResponseBodyBytesToRead> NavigationLoader::determine_response_handling(Optional<ReadonlyBytes> resource_header) const
{
    auto const* navigation_params = result().navigation_params.get_pointer<NavigationParams>();
    if (response_creates_navigation_error_document())
        return Web::HTML::NavigationResponseHandling {};
    VERIFY(navigation_params);
    auto const& response = *navigation_params->response;
    auto const& header_list = response.header_list();

    // 5. Queue a global task on the navigation and traversal task source, given navigable's active window, to run these
    //    steps:
    //    5. Otherwise, if navigationParams's response has a `Content-Disposition` header specifying the attachment
    //       disposition type, then: [...]
    if (HTTP::parse_content_disposition(*header_list).is_attachment)
        return Web::HTML::NavigationResponseHandling { Web::HTML::NavigationResponseHandledAsADownload {} };

    //    6. Otherwise, if navigationParams's response's status is not 204 and is not 205, then set entry's document
    //       state's document to the result of loading a document given navigationParams, sourceSnapshotParams, and
    //       entry's document state's initiator origin.
    if (response.status() == 204 || response.status() == 205)
        return Web::HTML::NavigationResponseHandling {};

    if (auto const* body = navigation_params->response_body.get_pointer<ByteBuffer>())
        resource_header = body->bytes();
    else if (navigation_params->response_body.has<Empty>())
        resource_header = ReadonlyBytes {};

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#loading-a-document
    // 1. Let type be the computed type of navigationParams's response.
    auto type = Web::HTML::computed_type_of_a_navigation_response(*header_list, resource_header);
    if (!type.has_value())
        return ResponseBodyBytesToRead { Web::MimeSniff::MAXIMUM_RESOURCE_HEADER_SIZE };

    // AD-HOC: Match other browsers and show a UA error page for an empty HTTP error response to a top-level navigation.
    auto is_error_response_to_a_top_level_navigation = m_navigable && m_navigable->is_top_level_traversable() && response.status() >= 400 && response.status() <= 599;
    if (is_error_response_to_a_top_level_navigation && !resource_header.has_value())
        return ResponseBodyBytesToRead { 1 };
    if (is_error_response_to_a_top_level_navigation && resource_header->is_empty())
        return Web::HTML::NavigationResponseHandling { Web::HTML::NavigationResponseCreatesAnHTTPErrorPage {} };

    // 2. If the user agent has been configured to process resources of the given type using some mechanism other than
    //    rendering the content in a navigable, then skip this step.
    //    Otherwise, if the type is one of the following types: [...]
    if (auto algorithm = Web::HTML::document_loading_algorithm_for_type(*type); algorithm.has_value())
        return Web::HTML::NavigationResponseHandling { Web::HTML::NavigationResponseLoadsADocument { *algorithm, type->serialized() } };

    // FIXME: 3. If, given type, the new resource is to be handled by displaying some sort of inline content, e.g., a
    //           native rendering of the content or an error message because the specified type is not supported, then
    //           return the result of creating a document for inline content that doesn't have a DOM given
    //           navigationParams's navigable, navigationParams's id, navigationParams's navigation timing type, and
    //           navigationParams's user involvement.

    // 4. Otherwise, the document's type is such that the resource will not affect navigationParams's navigable, e.g.,
    //    because the resource is to be handed to an external application or because it is an unknown type that will be
    //    processed by handle as a download. Hand-off to external software given navigationParams's response,
    //    navigationParams's navigable, navigationParams's final sandboxing flag set, sourceSnapshotParams's has
    //    transient activation, and initiatorOrigin.
    // AD-HOC: No external software takes responses, so the response is handled as a download, as an attachment is.
    return Web::HTML::NavigationResponseHandling { Web::HTML::NavigationResponseHandledAsADownload {} };
}

Web::HTML::NavigationResponseBodyHandle* NavigationLoader::response_body_handle()
{
    if (auto* params = m_result->navigation_params.get_pointer<NavigationParams>())
        return params->response_body.get_pointer<Web::HTML::NavigationResponseBodyHandle>();
    return nullptr;
}

NavigationLoader::NavigationLoader(Web::HTML::NavigationPopulationRequest request)
    : m_request(move(request))
{
}

NavigationLoader::~NavigationLoader()
{
    release_response_body();
    report_webdriver_bidi_response_end("Navigation ended before a document took its response"sv);
}

// Returns whether a redirect replaced the entry's fragment directive.
static bool apply_navigation_population_result(Web::HTML::NavigationPopulationRequest& request, NavigationPopulationResult const& result)
{
    if (result.replacement_document_state.has_value())
        request.history_entry.document_state = *result.replacement_document_state;
    if (result.navigation_same_site_status.has_value())
        request.history_entry.document_state.navigation_same_site_status = *result.navigation_same_site_status;
    bool replace_fragment_directive = false;
    if (result.redirected_url.has_value()) {
        auto redirected_url = *result.redirected_url;
        auto fragment_directive = Web::HTML::remove_the_fragment_directive(redirected_url);
        replace_fragment_directive = fragment_directive.has_value() || result.redirect_replaced_fragment;
        if (replace_fragment_directive)
            request.history_entry.directive_state_value = move(fragment_directive);
        request.history_entry.url = move(redirected_url);
    }
    if (result.classic_history_api_state.has_value())
        request.history_entry.classic_history_api_state = *result.classic_history_api_state;
    if (result.resource_cleared)
        request.history_entry.document_state.resource = Empty {};
    return replace_fragment_directive;
}

void NavigationLoader::did_finish_navigation_params_creation(NavigationPopulationResult result, Optional<String> webdriver_bidi_context)
{
    VERIFY(!m_result.has_value());
    VERIFY(!m_response_body_request);
    VERIFY(!m_completion_steps);

    m_replace_fragment_directive = apply_navigation_population_result(m_request, result);
    m_result = move(result);

    auto const* navigation_params = m_result->navigation_params.get_pointer<NavigationParams>();
    if (navigation_params && webdriver_bidi_context.has_value() && navigation_params->webdriver_bidi_network_response.is_object())
        m_webdriver_bidi_response_end = WebDriverBiDiResponseEnd { webdriver_bidi_context.release_value(), navigation_params->webdriver_bidi_network_response.as_object() };
}

Optional<NavigationLoader::WebDriverBiDiResponseEnd> NavigationLoader::take_webdriver_bidi_response_end()
{
    auto end = move(m_webdriver_bidi_response_end);
    m_webdriver_bidi_response_end.clear();
    return end;
}

void NavigationLoader::report_webdriver_bidi_response_end(Optional<StringView> error, Requests::RequestTimingInfo const* timing_info)
{
    auto end = take_webdriver_bidi_response_end();
    if (auto* bidi = WebDriverBiDi::the(); bidi && end.has_value())
        bidi->navigation_response_finished(end->context, end->network_response, 0, timing_info, error);
}

bool NavigationLoader::attempt_to_populate_the_history_entrys_document(CanonicalSessionHistoryEntry& entry, CanonicalNavigable& navigable, WebContentPage& population_page, Optional<WebContentPage::SourceOfNavigation> const& source, AllowPOST allow_POST, MayReadLocalFile may_read_local_file, RedirectsUpdateEntry redirects_update_entry, PopulationCompletionSteps completion_steps)
{
    m_entry = entry;
    m_navigable = navigable.make_weak_ptr();
    m_population_page = population_page;
    if (source.has_value() && m_request.source_snapshot_params.has_transient_activation && source->page->is_open() && source->page->has_traversable() && source->page->has_transient_user_activation())
        m_source_page = source->page;
    // NB: The source document can be gone by now, which leaves the navigation's initiator origin.
    if (source.has_value())
        m_source_origin = source->client_context->origin;
    else if (m_request.source_snapshot_params.fetch_client.has_value())
        m_source_origin = m_request.history_entry.document_state.initiator_origin;
    m_redirects_update_entry = redirects_update_entry;
    m_population_completion_steps = move(completion_steps);
    m_navigation_params_creation = population_page.start_creating_navigation_params(navigable, m_request, source, allow_POST, may_read_local_file, [weak_this = make_weak_ptr()](NavigationPopulationResult result) {
        if (weak_this)
            weak_this->did_create_navigation_params(move(result));
    });
    if (!m_navigation_params_creation) {
        m_population_completion_steps = nullptr;
        return false;
    }
    return true;
}

void NavigationLoader::did_create_navigation_params(NavigationPopulationResult result)
{
    if (!m_navigation_params_creation || !m_navigable)
        return;
    NonnullRefPtr protector = *this;
    NonnullRefPtr creation = m_navigation_params_creation.release_nonnull();
    auto& navigable = *m_navigable;

    did_finish_navigation_params_creation(move(result), WebDriverBiDi::navigable_id(navigable));
    if (m_redirects_update_entry == RedirectsUpdateEntry::Yes)
        MUST(m_entry->update_from_descriptor(Web::HTML::create_session_history_entry_descriptor(m_request.history_entry, 0)));

    // 5.3. If navigationParams is a non-fetch scheme navigation params:
    if (auto const* params = m_result->navigation_params.get_pointer<Web::HTML::NonFetchSchemeNavigationParams>()) {
        // 1. Set entry's document state's document to the result of running attempt to create a non-fetch scheme
        //    document given navigationParams.
        // NB: The handoff leaves the document null.
        // 2. Set saveExtraDocumentState to false.
        // NB: There is no document whose state could be saved in step 5.7.
        attempt_to_create_a_non_fetch_scheme_document(params->url, params->initiator_origin);
        return;
    }

    if (!acquire_response_body_fetched_through(creation->response_body_client(), creation->response_body_request(), creation->same_site_context())) {
        complete_population(nullptr);
        return;
    }
    check_whether_the_response_creates_its_document(navigable, navigation_response_violation_reporter(navigable));

    decide_response_handling();
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#attempt-to-create-a-non-fetch-scheme-document
void NavigationLoader::attempt_to_create_a_non_fetch_scheme_document(URL::URL const& url, URL::Origin const& initiator_origin)
{
    auto& navigable = *m_navigable;
    auto& population_page = *m_population_page;
    auto const& ongoing_navigation = navigable.ongoing_navigation();

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#process-a-navigate-response
    // NB: The reload job keeps its traversal marker while it populates the entry.
    auto is_reload_traversal = m_request.navigation_timing_type == Web::Bindings::NavigationTimingType::Reload
        && ongoing_navigation.has<CanonicalNavigable::Traversal>();
    if (!population_page.is_open()
        || (m_request.navigation_id.has_value() && navigable.ongoing_navigation_id() != m_request.navigation_id && !is_reload_traversal)) {
        complete_population(nullptr);
        return;
    }

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#hand-off-to-external-software
    auto const sandboxing_flags = m_request.target_snapshot_params.sandboxing_flags;
    auto has_transient_activation = m_source_page && m_source_page->is_open() && m_source_page->has_traversable() && m_source_page->has_transient_user_activation();
    auto blocked_by_sandbox = !navigable.is_top_level_traversable()
        && has_flag(sandboxing_flags, Web::HTML::SandboxingFlagSet::SandboxedCustomProtocols)
        && (has_flag(sandboxing_flags, Web::HTML::SandboxingFlagSet::SandboxedTopLevelNavigationWithUserActivation) || !has_transient_activation);
    if (!blocked_by_sandbox)
        population_page.handle_external_url_from_navigation(url, initiator_origin, has_transient_activation);

    // Resolving an external handler cannot populate a document. Finish the navigation while the view works on it.
    if (!m_population_completion_steps || !m_navigable)
        return;
    if (auto* bidi = WebDriverBiDi::the())
        bidi->navigation_failed(*m_navigable, { .id = m_request.navigation_id, .status = WebDriverBiDi::NavigationStatusType::Canceled, .url = m_request.history_entry.url });
    complete_population(population_page);
}

void NavigationLoader::decide_response_handling()
{
    auto handling = determine_response_handling({});
    auto const* bytes_to_read = handling.get_pointer<ResponseBodyBytesToRead>();
    if (!bytes_to_read) {
        did_decide_response_handling(handling.get<Web::HTML::NavigationResponseHandling>());
        return;
    }

    if (!m_response_body_request || !m_response_body_request_server || !m_response_body_transfer_lease.has_value()) {
        complete_population(nullptr);
        return;
    }
    auto prefix = m_response_body_request_server->control_client().read_response_body_prefix(*m_response_body_transfer_lease, bytes_to_read->byte_count);
    prefix->when_resolved([weak_this = make_weak_ptr()](Requests::RequestControlClient::ResponseBodyPrefix const& prefix) {
        auto self = weak_this.strong_ref();
        if (!self || !self->m_population_completion_steps)
            return;
        if (!prefix.bytes.has_value() || self->is_no_longer_the_ongoing_navigation()) {
            self->end_population_before_deciding_response_handling();
            return;
        }
        auto handling = self->determine_response_handling(prefix.bytes->bytes()).get<Web::HTML::NavigationResponseHandling>();
        self->did_decide_response_handling(move(handling), prefix.timing_info.has_value() ? &*prefix.timing_info : nullptr);
    });
    prefix->when_rejected([weak_this = make_weak_ptr()](Error&) {
        if (auto self = weak_this.strong_ref(); self && self->m_population_completion_steps)
            self->end_population_before_deciding_response_handling();
    });
}

// AD-HOC: A navigation that is no longer the ongoing navigation when its response's type is known does not act on
//         its response. A reload whose traversal is ongoing still is.
bool NavigationLoader::is_no_longer_the_ongoing_navigation() const
{
    if (!m_navigable || !m_request.navigation_id.has_value())
        return false;
    if (m_request.navigation_timing_type == Web::Bindings::NavigationTimingType::Reload && m_navigable->ongoing_navigation().has<CanonicalNavigable::Traversal>())
        return false;
    auto ongoing_navigation_id = m_navigable->ongoing_navigation_id();
    return !ongoing_navigation_id.has_value() || *ongoing_navigation_id != m_request.navigation_id;
}

void NavigationLoader::end_population_before_deciding_response_handling()
{
    // NB: No process adopts the body, so none reports the request's end to DevTools.
    auto const* body_handle = response_body_handle();
    auto view = m_navigable ? m_navigable->top_level_traversable().view() : Optional<ViewImplementation&> {};
    if (body_handle && body_handle->devtools_request_id.has_value() && view.has_value()) {
        Web::Fetch::Engine::Event::TransportActivity::RequestFinished finished { .total_size = 0, .timing_info = {}, .network_error = Requests::NetworkError::Unknown };
        view->did_receive_network_activity(*body_handle->devtools_request_id, { .request_id = {}, .activity = move(finished) });
    }
    complete_population(nullptr);
}

void NavigationLoader::did_decide_response_handling(Web::HTML::NavigationResponseHandling handling, Requests::RequestTimingInfo const* empty_body_timing)
{
    if (!m_navigable)
        return;
    NonnullRefPtr protector = *this;
    auto& navigable = *m_navigable;
    auto& population_page = *m_population_page;
    m_result->response_handling = move(handling);

    // 5.5. Handle an attachment as a download. Loading an unknown type can also produce a download.
    if (m_result->response_handling.has<Web::HTML::NavigationResponseHandledAsADownload>()) {
        population_page.handle_navigation_response_as_a_download(*this);
        release_response_body();
        m_result->navigation_params.get<NavigationParams>().response_body = Empty {};
        complete_population(population_page);
        return;
    }

    if (m_result->response_handling.has<Empty>() && !response_creates_navigation_error_document()) {
        // A 204 or 205 has no document to populate.
        finish_response_without_body(nullptr);
        complete_population(population_page);
        return;
    }

    if (m_result->response_handling.has<Web::HTML::NavigationResponseCreatesAnHTTPErrorPage>()) {
        auto& params = m_result->navigation_params.get<NavigationParams>();
        auto const& response = *params.response;
        m_navigation_error = Web::HTML::NavigationErrorPage {
            .failed_url = response.url().value(),
            .message = Utf16String::formatted("HTTP error: {} {}", response.status(), response.status_message()),
        };
        finish_response_without_body(empty_body_timing);
        params.response_body = Empty {};
        if (!m_population_completion_steps || !m_navigable)
            return;
    }

    m_document_state = m_entry->document_state;
    auto page_or_error = navigable.obtain_page_to_populate_document(*m_entry, *this, population_page);
    if (!page_or_error.is_error())
        m_populated_document = page_or_error.value().document;

    // Obtaining the page can replace the tab's process, whose change callbacks can cancel the population.
    if (!m_population_completion_steps) {
        abandon_populated_document();
        return;
    }
    if (page_or_error.is_error()) {
        warnln("Unable to obtain a page to populate the navigation's document: {}", page_or_error.error());
        complete_population(nullptr);
        return;
    }
    choose_page_to_populate(page_or_error.value().page);
    queue_population_task();
}

void NavigationLoader::choose_page_to_populate(WebContentPage& page)
{
    m_page_to_populate = page;
}

RefPtr<CanonicalDocument> NavigationLoader::take_populated_document()
{
    return move(m_populated_document);
}

void NavigationLoader::queue_population_task()
{
    // Wait for the destination RequestServer to acknowledge the import before the page adopts it.
    move_response_body_to(m_page_to_populate->client().request_server_site_bindings(), [weak_this = make_weak_ptr()](bool succeeded) {
        if (!weak_this || !weak_this->m_population_completion_steps)
            return;
        if (!succeeded || !weak_this->m_page_to_populate->is_open()) {
            weak_this->complete_population(nullptr);
            return;
        }
        weak_this->let_host_adopt_response_body(*weak_this->m_page_to_populate, [weak_this](bool designated) {
            if (weak_this)
                weak_this->complete_population(designated ? weak_this->m_page_to_populate : nullptr);
        });
    });
}

void NavigationLoader::complete_population(RefPtr<WebContentPage> page)
{
    if (!m_population_completion_steps)
        return;
    if (page && !page->is_open())
        page = nullptr;
    if (!page)
        abandon_populated_document();
    NonnullRefPtr protector = *this;
    auto completion_steps = move(m_population_completion_steps);
    completion_steps(move(page));
    m_populated_document = nullptr;
}

void NavigationLoader::cancel()
{
    m_navigation_params_creation = nullptr;
    if (!m_population_completion_steps)
        return;
    m_population_completion_steps = nullptr;
    abandon_populated_document();
}

void NavigationLoader::abandon_populated_document()
{
    if (auto document = move(m_populated_document); document && m_navigable)
        m_navigable->abandon_populated_document(*m_document_state, *document);
}

// https://html.spec.whatwg.org/multipage/browsers.html#check-a-navigation-response's-adherence-to-its-embedder-policy
// NB: response is only used for violation reports, which are not queued.
static bool check_a_navigation_responses_adherence_to_its_embedder_policy(CanonicalNavigable const& navigable, Web::HTML::EmbedderPolicy const& response_policy)
{
    // 1. If navigable is not a child navigable, then return true.
    auto const* container_document = navigable.container_document();
    if (!container_document)
        return true;

    // 2. Let parentPolicy be navigable's container document's policy container's embedder policy.
    auto const& parent_policy = container_document->embedder_policy();

    // FIXME: 3. If parentPolicy's report-only value is compatible with cross-origin isolation and responsePolicy's value
    //           is not, then queue a cross-origin embedder policy inheritance violation with response, "navigation",
    //           parentPolicy's report-only reporting endpoint, "reporting", and navigable's container document's
    //           relevant settings object.

    // 4. If parentPolicy's value is not compatible with cross-origin isolation or responsePolicy's value is compatible
    //    with cross-origin isolation, then return true.
    if (!Web::HTML::is_compatible_with_cross_origin_isolation(parent_policy.value) || Web::HTML::is_compatible_with_cross_origin_isolation(response_policy.value))
        return true;

    // FIXME: 5. Queue a cross-origin embedder policy inheritance violation with response, "navigation", parentPolicy's
    //           reporting endpoint, "enforce", and navigable's container document's relevant settings object.

    // 6. Return false.
    return false;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#attempt-to-populate-the-history-entry's-document
// NB: The UI process runs the checks that decide whether the response creates its document, as it holds navigable's
//     ancestors' documents.
void NavigationLoader::check_whether_the_response_creates_its_document(CanonicalNavigable const& navigable, NavigationResponseViolationReporter const& report_violation)
{
    auto* navigation_params = m_result->navigation_params.get_pointer<NavigationParams>();
    if (!navigation_params)
        return;

    auto const& response_url = navigation_params->response->url().value();
    auto const& csp_list = navigation_params->policy_container->csp_list;
    Vector<URL::Origin> container_document_origins;
    for (auto const* ancestor = navigable.parent(); ancestor; ancestor = ancestor->parent())
        container_document_origins.append(ancestor->active_document().origin());
    Web::ContentSecurityPolicy::NavigationResponseViolationReporter report_response_violation = [&](NonnullRefPtr<Web::ContentSecurityPolicy::Policy const> policy, Utf16FlyString const& directive_name) {
        report_violation(*policy, directive_name, response_url);
    };

    auto blocked_with = [&] -> Optional<Utf16String> {
        // 5. Queue a global task on the navigation and traversal task source, given navigable's active window, to run
        //    these steps:
        //    4. Otherwise, if any of the following are true:
        //       - navigationParams is null;
        //       - the result of should navigation response to navigation request of type in target be blocked by
        //         Content Security Policy? given navigationParams's request, navigationParams's response,
        //         navigationParams's policy container's CSP list, cspNavigationType, and navigable is "Blocked";
        // FIXME: File spec issue stating that the request can be null (e.g. from a srcdoc resource).
        if (navigation_params->request
            && Web::ContentSecurityPolicy::should_navigation_response_to_navigation_request_of_type_in_target_be_blocked_by_content_security_policy(response_url, csp_list, container_document_origins, report_response_violation) == Web::ContentSecurityPolicy::Directives::Directive::Result::Blocked) {
            return "The request was denied."_utf16;
        }

        //       - navigationParams's reserved environment is non-null and the result of checking a navigation
        //         response's adherence to its embedder policy given navigationParams's response, navigable, and
        //         navigationParams's policy container's embedder policy is false; or
        if (navigation_params->reserved_environment.has_value()
            && !check_a_navigation_responses_adherence_to_its_embedder_policy(navigable, navigation_params->policy_container->embedder_policy)) {
            return "Blocked by Cross-Origin-Embedder-Policy"_utf16;
        }

        //       - the result of checking a navigation response's adherence to `X-Frame-Options` given
        //         navigationParams's response, navigable, navigationParams's policy container's CSP list, and
        //         navigationParams's origin is false,
        if (!Web::HTML::check_a_navigation_responses_adherence_to_x_frame_options(navigation_params->response->header_list(), container_document_origins, csp_list, navigation_params->origin))
            return "The request was denied."_utf16;
        return {};
    }();

    if (!blocked_with.has_value())
        return;

    m_navigation_error = Web::HTML::NavigationErrorPage { .failed_url = response_url, .message = *blocked_with };
    auto error = blocked_with->to_utf8();
    report_webdriver_bidi_response_end(error.bytes_as_string_view());
    release_response_body();
    navigation_params->response_body = Empty {};
}

bool NavigationLoader::acquire_response_body_fetched_through(RefPtr<NavigationRequestServerClient> client, RefPtr<Requests::Request> request, HTTP::Cookie::SameSiteContext same_site_context)
{
    VERIFY(m_result.has_value());
    VERIFY(!m_response_body_request);
    VERIFY(!m_completion_steps);

    auto const* body_handle = response_body_handle();
    if (!body_handle)
        return true;
    Requests::RequestTransferLeaseKey transfer_lease { body_handle->request_server_client_id, body_handle->request_server_request_id };
    if (!client || !request || body_handle->request_server_client_id != client->client_id() || request->transfer_lease() != transfer_lease)
        return false;

    // The response lives in the RequestServer of the client that fetched it, which holds it until a host adopts it.
    auto request_server = RequestServerManager::the().instance_for_client(transfer_lease.source_client_id);
    if (!request_server)
        return false;
    m_response_body_client = move(client);
    m_response_body_request = move(request);
    m_response_body_request_server = request_server;
    m_response_body_transfer_lease = transfer_lease;
    m_same_site_context = same_site_context;
    return true;
}

Optional<NavigationLoader::ResponseBodyForDownload> NavigationLoader::response_body_for_a_download() const
{
    if (!m_response_body_request || !m_response_body_transfer_lease.has_value())
        return {};
    return ResponseBodyForDownload {
        .transfer_lease = *m_response_body_transfer_lease,
        .owner_client_id = m_response_body_request->request_server_client_id(),
        .same_site_context = m_same_site_context,
    };
}

void NavigationLoader::did_hand_response_body_to_a_download()
{
    m_response_body_was_handed_off = true;
}

void NavigationLoader::set_response_body_callbacks(Requests::Request& request)
{
    auto weak_this = make_weak_ptr();
    request.set_unbuffered_request_callbacks(
        // NB: The request owns its callbacks, so it is alive while they run.
        [weak_this](NonnullRefPtr<HTTP::HeaderList>, Optional<u32>, Optional<String> const&, Requests::CacheState) {
            if (auto* loader = weak_this.ptr())
                loader->did_acquire(true);
        },
        [](Requests::ResponseData) { },
        [](Core::ImmutableBytes) { },
        [weak_this](u64, Requests::RequestTimingInfo const&, Optional<Requests::NetworkError>) {
            if (auto* loader = weak_this.ptr())
                loader->did_acquire(false);
        });
}

void NavigationLoader::move_response_body_to(RequestServerSiteBindings const& host_bindings, Function<void(bool)> completion_steps)
{
    VERIFY(!m_completion_steps);
    m_completion_steps = move(completion_steps);

    auto* body_handle = response_body_handle();
    if (!body_handle) {
        did_acquire(true);
        return;
    }

    // The host adopts the response through its client of the RequestServer of the document's top-level site.
    auto top_level_site = m_top_level_site;
    auto client_id = host_bindings.client_id_for(top_level_site);
    if (!client_id.has_value()) {
        top_level_site = {};
        client_id = host_bindings.client_id();
    }
    auto request_server_or_null = client_id.has_value() ? RequestServerManager::the().instance_for_client(*client_id) : nullptr;
    if (!request_server_or_null) {
        did_acquire(false);
        return;
    }
    auto& request_server = *request_server_or_null;
    body_handle->request_server_top_level_site = top_level_site;

    if (request_server.is_retired() || (m_response_body_request_server && m_response_body_request_server->is_retired())) {
        did_acquire(false);
        return;
    }
    if (!m_response_body_request || !m_response_body_request_server || m_response_body_request_server.ptr() == &request_server) {
        did_acquire(true);
        return;
    }

    // NB: The UI process adopts the response from the client that fetched it, to move it to the other RequestServer.
    auto adopted = m_response_body_request_server->ui_client().adopt_request(m_response_body_transfer_lease->source_client_id, m_response_body_transfer_lease->source_request_id, Requests::RequestClient::TransferLease::Yes, m_response_body_request->request_server_client_id());
    if (!adopted) {
        did_acquire(false);
        return;
    }
    adopted->set_body_delivery_paused(true);
    // NB: The UI process's client holds the lease from here, so it is the one to release it if the move fails.
    m_response_body_request = adopted;
    auto exported = m_response_body_request_server->ui_client().export_request(*adopted);
    if (exported.is_error()) {
        warnln("Unable to move a navigation response between RequestServers: {}", exported.error());
        did_acquire(false);
        return;
    }

    auto request = request_server.ui_client().import_request(exported.release_value(), Requests::RequestClient::TransferLease::Yes);
    if (!request) {
        did_acquire(false);
        return;
    }
    request->set_body_delivery_paused(true);
    set_response_body_callbacks(*request);
    m_response_body_request = request;
    m_response_body_request_server = request_server;

    // The handle names the lease the host adopts, which is now the UI process's request in the host's RequestServer.
    body_handle->request_server_client_id = request_server.ui_client().request_server_client_id();
    body_handle->request_server_request_id = request->id();
    m_response_body_transfer_lease = Requests::RequestTransferLeaseKey { body_handle->request_server_client_id, body_handle->request_server_request_id };
}

void NavigationLoader::let_host_adopt_response_body(WebContentPage const& host, Function<void(bool)> steps)
{
    VERIFY(m_result.has_value());
    VERIFY(!m_steps_after_adopter_designation);

    auto* host_process = host.routed_connection();

    // The host adopts the response through its client of the RequestServer that the body handle names.
    Optional<int> host_client_id;
    if (auto const* body_handle = response_body_handle(); body_handle && host_process)
        host_client_id = host_process->request_server_site_bindings().client_id_for(body_handle->request_server_top_level_site);
    if (!m_response_body_request || !m_response_body_request_server || m_response_body_request_server->is_retired() || !host_client_id.has_value()) {
        steps(true);
        return;
    }

    m_steps_after_adopter_designation = move(steps);
    auto designation = m_response_body_request_server->control_client().designate_request_adopter(*m_response_body_transfer_lease, *host_client_id);
    auto weak_this = make_weak_ptr();
    designation->when_resolved([weak_this](Empty) {
        if (auto* loader = weak_this.ptr())
            loader->did_designate_response_body_adopter(true);
    });
    designation->when_rejected([weak_this](Error&) {
        if (auto* loader = weak_this.ptr())
            loader->did_designate_response_body_adopter(false);
    });
}

void NavigationLoader::did_designate_response_body_adopter(bool designated)
{
    if (auto steps = move(m_steps_after_adopter_designation))
        steps(designated);
}

static Web::HTML::NavigationResponseDescriptor take_response_for_document(NavigationParams& params)
{
    auto const& response = *params.response;
    auto holds_body = params.response_body.has<ByteBuffer>();
    return {
        .url_list = response.url_list(),
        .status = response.status(),
        .status_message = response.status_message(),
        .headers = response.header_list()->headers(),
        .timing_allow_passed = response.timing_allow_passed(),
        .cache_state = response.cache_state(),
        .redirect_taint = response.redirect_taint(),
        .body = move(params.response_body),
        .encoded_body_size = holds_body ? response.body_info().encoded_size : 0,
        .decoded_body_size = holds_body ? response.body_info().decoded_size : 0,
        .webdriver_bidi_network_response = move(params.webdriver_bidi_network_response),
    };
}

static Optional<Web::HTML::NavigationFetchTimingInfoDescriptor> timing_info_for_document(NavigationParams const& params)
{
    if (!params.fetch_timing_info)
        return {};
    return Web::Fetch::Infrastructure::create_navigation_fetch_timing_info_descriptor(*params.fetch_timing_info);
}

Web::HTML::NavigationPopulation NavigationLoader::take_population()
{
    auto result = m_result.release_value();
    Optional<Web::HTML::NavigationDocument> document;
    if (auto content = move(m_document_content); content.has_value()) {
        auto& params = m_inline_document_params.has_value() ? *m_inline_document_params : result.navigation_params.get<NavigationParams>();
        if (auto* viewer = content->get_pointer<Web::HTML::NavigationPDFViewer>()) {
            auto& pdf = result.navigation_params.get<NavigationParams>();
            *viewer = { take_response_for_document(pdf), timing_info_for_document(pdf) };
        }
        // NB: The error page for an empty HTTP error response stands in for the navigation's own document.
        auto is_inline_content = content->has<Web::HTML::NavigationErrorPage>() && !result.response_handling.has<Web::HTML::NavigationResponseCreatesAnHTTPErrorPage>();
        document = Web::HTML::NavigationDocument {
            .navigation_id = is_inline_content ? Optional<Utf16String> {} : m_request.navigation_id,
            .initialization = m_document_initialization.release_value(),
            .response = take_response_for_document(params),
            .fetch_timing_info = timing_info_for_document(params),
            .policy_container = params.policy_container->serialize(),
            .iframe_element_referrer_policy = params.iframe_element_referrer_policy,
            .about_base_url = move(params.about_base_url),
            .content = content.release_value(),
        };
        if (m_response_body_request)
            m_response_body_was_handed_off = true;
        m_webdriver_bidi_response_end.clear();
    }
    return {
        .navigable_id = m_request.navigable_id,
        .navigation_id = m_request.navigation_id,
        .navigation_timing_type = m_request.navigation_timing_type,
        .history_handling = m_request.history_handling,
        .user_involvement = m_request.user_involvement,
        .history_entry = m_request.history_entry,
        .was_redirected = result.redirected_url.has_value(),
        .replace_fragment_directive = m_replace_fragment_directive,
        .update_classic_history_api_state = result.classic_history_api_state.has_value(),
        .resource_cleared = result.resource_cleared,
        .document = move(document),
    };
}

void NavigationLoader::reclaim_response_body_after_failed_handoff()
{
    if (!m_response_body_was_handed_off)
        return;
    m_response_body_was_handed_off = false;
    release_response_body();
}

NavigationPopulationResult const& NavigationLoader::result() const
{
    VERIFY(m_result.has_value());
    return *m_result;
}

void NavigationLoader::set_document(CanonicalDocument const& document, Web::HTML::DocumentInitialization initialization)
{
    VERIFY(m_result.has_value());
    m_document_initialization = move(initialization);
    if (auto top_level_origin = document.top_level_origin(); top_level_origin.has_value())
        m_top_level_site = URL::Site::serialize_for_partitioning(*top_level_origin);

    auto* navigation_params = m_result->navigation_params.get_pointer<NavigationParams>();

    // 5.2. Let saveExtraDocumentState be true.
    // 5.4.3. Set saveExtraDocumentState to false.
    // NB: The UA error page for an empty HTTP error response also skips saving the document's origin and policy.
    auto creates_error_document = response_creates_navigation_error_document();
    auto save_extra_document_state = !creates_error_document;

    // 5.7. If entry's document state's document is not null:
    // 1. Set entry's document state's ever populated to true.
    auto& document_state = m_request.history_entry.document_state;
    document_state.ever_populated = true;

    // 2. If saveExtraDocumentState is true:
    if (save_extra_document_state) {
        // 1. Let document be entry's document state's document.
        // 2. Set entry's document state's origin to document's origin.
        document_state.origin = document.origin();

        // 3. If document's URL requires storing the policy container in history:
        if (Web::HTML::url_requires_storing_the_policy_container_in_history(document.creation_url())) {
            // 1. Assert: navigationParams is a navigation params (i.e., neither null nor a non-fetch scheme navigation params).
            VERIFY(navigation_params);

            // 2. Set entry's document state's history policy container to navigationParams's policy container.
            document_state.history_policy_container = navigation_params->policy_container->serialize();
        }
    }

    // 3. If entry's document state's request referrer is "client", and navigationParams is a navigation params
    //    (i.e., neither null nor a non-fetch scheme navigation params):
    if (document_state.request_referrer == Web::Fetch::Infrastructure::RequestReferrer::Client && navigation_params) {
        // 1. Assert: navigationParams's request is not null.
        // FIXME: The request can be null for a srcdoc resource.
        // 2. Set entry's document state's request referrer to navigationParams's request's referrer.
        if (navigation_params->request)
            document_state.request_referrer = navigation_params->request->referrer();
    }

    // https://wicg.github.io/scroll-to-text-fragment/#restricting-the-text-fragment
    if (!m_inline_document_params.has_value() && navigation_params && navigation_params->request) {
        m_document_initialization->text_directive_user_activation |= m_request.user_involvement == Web::HTML::UserNavigationInvolvement::Activation
            || m_request.user_involvement == Web::HTML::UserNavigationInvolvement::BrowserUI;
    }

    if (creates_error_document) {
        if (m_navigation_error.has_value()) {
            m_document_content = *m_navigation_error;
        } else {
            m_document_content = Web::HTML::NavigationErrorPage {
                .failed_url = m_result->redirected_url.value_or(m_request.history_entry.url),
                .message = m_result->navigation_params.get<Web::HTML::NavigationParamsNullOrError>().value_or("Unknown error"_utf16),
            };
        }
        m_document_content->get<Web::HTML::NavigationErrorPage>().report_navigation_failed = !m_result->response_handling.has<Web::HTML::NavigationResponseCreatesAnHTTPErrorPage>();
    } else if (m_inline_document_params.has_value()) {
        VERIFY(navigation_params);
        m_document_content = Web::HTML::NavigationPDFViewer {};
    } else {
        m_document_content = m_result->response_handling.get<Web::HTML::NavigationResponseLoadsADocument>();
    }
}

void NavigationLoader::finish_response_without_body(Requests::RequestTimingInfo const* timing_info)
{
    auto const* body_handle = response_body_handle();
    auto request_id = body_handle ? body_handle->devtools_request_id : Optional<u64> {};
    release_response_body();
    report_webdriver_bidi_response_end({}, timing_info);
    if (auto* view = m_population_page->view_if_exists(); view && request_id.has_value()) {
        Web::Fetch::Engine::Event::TransportActivity::RequestFinished finished {
            .total_size = 0,
            .timing_info = timing_info ? *timing_info : Requests::RequestTimingInfo {},
            .network_error = {},
        };
        view->did_receive_network_activity(*request_id, { .request_id = {}, .activity = move(finished) });
    }
}

void NavigationLoader::did_acquire(bool succeeded)
{
    if (!m_completion_steps)
        return;

    auto completion_steps = move(m_completion_steps);
    completion_steps(succeeded);
}

void NavigationLoader::release_response_body()
{
    if (!m_response_body_request)
        return;

    // Once the descriptor has been sent, the destination is responsible for adopting the request. Dropping our
    // local reference before that IPC is handled must not release the lease or cancel the request being transferred.
    if (m_response_body_was_handed_off) {
        m_response_body_request = nullptr;
        m_response_body_client = nullptr;
        return;
    }

    m_response_body_request->release_transfer_lease();
    m_response_body_request->stop();
    m_response_body_request = nullptr;
    m_response_body_client = nullptr;
}

NavigationResponseViolationReporter navigation_response_violation_reporter(CanonicalNavigable const& navigable)
{
    return [document = NonnullRefPtr { navigable.active_document() }, navigable_id = navigable.id()](Web::ContentSecurityPolicy::Policy const& policy, Utf16FlyString const& directive, URL::URL const& resource) {
        auto const& host = document->host();
        if (!host || !host->is_open())
            return;
        host->async_report_navigation_response_violation(navigable_id, policy.serialize(), directive.to_utf16_string(), resource);
    };
}

}
