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
#include <LibWebCommon/HTML/BrowsingContext.h>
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
#include <LibWebView/ExtensionContentScripts.h>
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
NavigationParams NavigationLoader::create_navigation_params_for_inline_content(URL::URL const& url, Web::HTML::SandboxingFlagSet sandboxing_flags, Optional<URL::Origin> const& source_origin) const
{
    // 1. Let origin be a new opaque origin.
    auto origin = URL::Origin::create_an_opaque_origin(source_origin);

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
NavigationLoader::DocumentToPlace NavigationLoader::choose_the_document(Web::HTML::NavigationDocumentContent content, IsNavigationFailure is_navigation_failure, Optional<DocumentCreator> const& initiator)
{
    VERIFY(!m_document_content.has_value());
    if (is_navigation_failure == IsNavigationFailure::Yes)
        report_navigation_failed(content.get<Web::HTML::NavigationErrorPage>().failed_url);

    // 5.4.1. Set entry's document state's document to the result of creating a document for inline content that
    //        doesn't have a DOM, given navigable, null, navTimingType, and userInvolvement.
    //        The inline content should indicate to the user the sort of error that occurred.
    if (auto const* error_page = content.get_pointer<Web::HTML::NavigationErrorPage>()) {
        // NB: The error page displays the failed URL, which a redirect may have hidden from the initiator.
        auto const& failed_url = error_page->failed_url;
        Optional<URL::Origin> source_origin;
        Optional<DocumentCreator> creator;
        if (failed_url.scheme() == "blob"sv)
            creator = m_result->blob_url_source.map([](auto const& source) { return source.creator; });
        else if (auto origin = failed_url.origin(); !origin.is_opaque())
            source_origin = move(origin);
        if (!source_origin.has_value() && !creator.has_value() && failed_url == m_requested_url)
            creator = initiator;
        if (creator.has_value())
            source_origin = creator->origin;

        m_document_content = move(content);
        m_inline_document_params = create_navigation_params_for_inline_content(URL::about_error(), {}, source_origin);
        return {
            .navigation_params = *m_inline_document_params,
            .creator = move(creator),
        };
    }

    auto const& fetched_navigation_params = m_result->navigation_params.get<NavigationParams>();
    auto const& url = m_request.history_entry.url;
    Optional<DocumentCreator> creator;
    bool is_local_file_blob = false;
    if (auto const& source = m_result->blob_url_source; url.scheme() == "blob"sv && source.has_value()) {
        creator = source->creator;
        is_local_file_blob = source->is_local_file_content && source->creator.origin.is_same_origin(fetched_navigation_params.origin);
    }

    auto const& document_type = content.get<Web::HTML::NavigationResponseLoadsADocument>();
    if (document_type.algorithm != Web::HTML::DocumentLoadingAlgorithm::PDF) {
        if (url.scheme().is_one_of("data"sv, "file"sv) || Web::HTML::url_matches_about_blank(url) || Web::HTML::url_matches_about_srcdoc(url))
            creator = initiator;
        m_document_content = move(content);
        return {
            .navigation_params = fetched_navigation_params,
            .creator = move(creator),
            .is_local_file_blob = is_local_file_blob,
        };
    }

    // NB: The viewer displays the PDF's final URL and keeps the target's sandboxing flags.
    m_document_content = Web::HTML::NavigationPDFViewer {};
    m_inline_document_params = create_navigation_params_for_inline_content(fetched_navigation_params.response->url().value(), m_request.target_snapshot_params.sandboxing_flags, fetched_navigation_params.origin);
    // NB: The PDF viewer keeps the iframe element referrer policy and fetch timing of the navigation params.
    m_inline_document_params->iframe_element_referrer_policy = fetched_navigation_params.iframe_element_referrer_policy;
    m_inline_document_params->fetch_timing_info = fetched_navigation_params.fetch_timing_info;
    // NB: A file-backed PDF is placed with local file content, even though its viewer has a new opaque origin.
    return {
        .navigation_params = *m_inline_document_params,
        .creator = move(creator),
        .is_local_file_blob = is_local_file_blob,
    };
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#loading-a-document
Variant<Web::HTML::NavigationResponseHandling, NavigationLoader::ResponseBodyBytesToRead> NavigationLoader::document_loading_result(Optional<ReadonlyBytes> resource_header) const
{
    auto const* navigation_params = &result().navigation_params.get<NavigationParams>();
    auto const& response = *navigation_params->response;
    auto const& header_list = response.header_list();

    if (auto const* body = navigation_params->response_body.get_pointer<ByteBuffer>())
        resource_header = body->bytes();
    else if (navigation_params->response_body.has<Empty>() && !navigation_params->service_worker_response_body)
        resource_header = ReadonlyBytes {};

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#loading-a-document
    // 1. Let type be the computed type of navigationParams's response.
    // AD-HOC: An embed element displays binary data that is served as text, since other browsers do not download it.
    auto container_local_name = [&]() -> Optional<Utf16FlyString> {
        if (!m_navigable)
            return {};
        auto container = m_navigable->container();
        return container.has_value() ? container->element.local_name : Optional<Utf16FlyString> {};
    }();
    auto scheme = container_local_name == "embed"_utf16_fly_string ? ""sv : response.url()->scheme();
    auto type = Web::HTML::computed_type_of_a_navigation_response(scheme, *header_list, resource_header);
    if (!type.has_value())
        return ResponseBodyBytesToRead { Web::MimeSniff::MAXIMUM_RESOURCE_HEADER_SIZE };

    auto algorithm = Web::HTML::document_loading_algorithm_for_type(*type);

    // AD-HOC: Match other browsers and show a UA error page for an HTTP error response of a type that is not displayed.
    auto is_error_response = m_navigable && response.status() >= 400 && response.status() <= 599;
    if (is_error_response && !algorithm.has_value())
        return Web::HTML::NavigationResponseHandling { Web::HTML::NavigationResponseCreatesAnHTTPErrorPage {} };

    // AD-HOC: Match other browsers and show a UA error page for an empty HTTP error response to a top-level navigation.
    auto is_error_response_to_a_top_level_navigation = is_error_response && m_navigable->is_top_level_traversable();
    if (is_error_response_to_a_top_level_navigation && !resource_header.has_value())
        return ResponseBodyBytesToRead { 1 };
    if (is_error_response_to_a_top_level_navigation && resource_header->is_empty())
        return Web::HTML::NavigationResponseHandling { Web::HTML::NavigationResponseCreatesAnHTTPErrorPage { .response_is_empty = true } };

    // 2. If the user agent has been configured to process resources of the given type using some mechanism other than
    //    rendering the content in a navigable, then skip this step.
    //    Otherwise, if the type is one of the following types: [...]
    if (algorithm.has_value())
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
    , m_requested_url(m_request.history_entry.url)
{
}

NavigationLoader::~NavigationLoader()
{
    release_response_body();
    report_webdriver_bidi_response_end("Navigation ended before a document took its response"sv);
}

void NavigationLoader::did_finish_navigation_params_creation(NavigationPopulationResult result, Optional<String> webdriver_bidi_context)
{
    VERIFY(!m_result.has_value());
    VERIFY(!m_response_body_request);
    VERIFY(!m_completion_steps);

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

static bool page_has_transient_activation(Web::PageId page_id)
{
    auto page = WebContentPage::page_with_id(page_id);
    return page && page->is_open() && page->has_traversable() && page->has_transient_user_activation();
}

bool NavigationLoader::attempt_to_populate_the_history_entrys_document(CanonicalSessionHistoryEntry& entry, CanonicalNavigable& navigable, WebContentPage& population_page, WebContentPage::NavigationInitiator const& initiator, AllowPOST allow_POST, MayReadLocalFile may_read_local_file, PopulationCompletionSteps completion_steps)
{
    m_entry = entry;
    m_navigable = navigable.make_weak_ptr();
    m_displayed_document_id = navigable.active_document().id();
    // AD-HOC: A population started while a traversal is the ongoing navigation expects that traversal to stay ongoing.
    if (auto const* traversal = navigable.ongoing_navigation().get_pointer<OngoingTraversal>())
        m_expected_ongoing_navigation = *traversal;
    else if (m_request.navigation_id.has_value())
        m_expected_ongoing_navigation = *m_request.navigation_id;
    m_population_page = population_page;
    auto const* source = initiator.get_pointer<WebContentPage::SourceOfNavigation>();
    if (source) {
        m_source_page_id = source->page_id;
        m_source_snapshot_has_transient_activation = m_request.source_snapshot_params.has_transient_activation && page_has_transient_activation(source->page_id);
    }
    // NB: The source document can be gone by now, which leaves the navigation's initiator origin.
    if (source)
        m_source_origin = source->client_context->origin;
    else if (m_request.source_snapshot_params.fetch_client.has_value())
        m_source_origin = m_request.history_entry.document_state.initiator_origin;
    m_population_completion_steps = move(completion_steps);
    m_navigation_params_creation = population_page.start_creating_navigation_params(navigable, m_request, m_expected_ongoing_navigation, initiator, allow_POST, may_read_local_file, entry.document_state->held_extension_uuid, [weak_this = make_weak_ptr()](NavigationPopulationResult result) {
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

    m_request.history_entry = creation->take_history_entry();
    m_page_cover_hold = creation->take_page_cover_hold();
    did_finish_navigation_params_creation(move(result), WebDriverBiDi::navigable_id(navigable));

    if (!acquire_response_body_fetched_through(creation->response_body_client(), creation->response_body_request(), creation->request())) {
        complete_population(nullptr);
        return;
    }

    if (!navigation_response_is_current()) {
        complete_population(nullptr);
        return;
    }
    set_is_waiting_for_response_body(false);
    process_navigation_response();
}

Optional<URL::URL const&> NavigationLoader::url_awaited_from_server() const
{
    if (m_is_waiting_for_response_body)
        return m_request.history_entry.url;
    if (m_navigation_params_creation)
        return m_navigation_params_creation->url_being_fetched();
    return {};
}

void NavigationLoader::set_is_waiting_for_response_body(bool is_waiting)
{
    m_is_waiting_for_response_body = is_waiting;
    if (!m_navigable || !m_navigable->is_top_level_traversable())
        return;
    if (auto view = m_navigable->top_level_traversable().view(); view.has_value())
        view->did_change_which_server_navigation_waits_for({});
}

bool NavigationLoader::navigation_response_is_current() const
{
    if (!m_navigable || m_navigable->ongoing_navigation() != m_expected_ongoing_navigation)
        return false;
    return m_expected_ongoing_navigation.has<Utf16String>() || m_navigable->active_document().id() == m_displayed_document_id;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#process-a-navigate-response
void NavigationLoader::process_navigation_response()
{
    auto& navigable = *m_navigable;
    // 5.3. If navigationParams is a non-fetch scheme navigation params:
    if (auto const* params = m_result->navigation_params.get_pointer<Web::HTML::NonFetchSchemeNavigationParams>()) {
        // 1. Set entry's document state's document to the result of running attempt to create a non-fetch scheme
        //    document given navigationParams.
        // NB: The handoff leaves the document null.
        attempt_to_create_a_non_fetch_scheme_document(params->url, params->initiator_origin);
        // 2. Set saveExtraDocumentState to false.
        // NB: There is no document whose state could be saved in step 5.7.
        complete_population(m_population_page);
        return;
    }

    // 5.4. Otherwise, if any of the following are true:
    //      - navigationParams is null;
    //      - the result of should navigation response to navigation request of type in target be blocked by Content
    //        Security Policy? given navigationParams's request, navigationParams's response, navigationParams's policy
    //        container's CSP list, cspNavigationType, and navigable is "Blocked";
    //      - navigationParams's reserved environment is non-null and the result of checking a navigation response's
    //        adherence to its embedder policy given navigationParams's response, navigable, and navigationParams's
    //        policy container's embedder policy is false; or
    //      - the result of checking a navigation response's adherence to `X-Frame-Options` given navigationParams's
    //        response, navigable, navigationParams's policy container's CSP list, and navigationParams's origin is
    //        false,
    //      then:
    if (auto const* error = m_result->navigation_params.get_pointer<Web::HTML::NavigationParamsNullOrError>()) {
        // INTEROP: A top-level navigation whose request the embedder canceled ends without a document, as one to a 204
        //          response does: the tab keeps its document, and its location shows that document's URL again. A
        //          frame still gets the error page, whose load event the container's page may wait for.
        if (m_result->was_canceled_by_embedder && m_navigable->is_top_level_traversable()) {
            report_navigation_failed(m_result->failed_url.value_or(m_request.history_entry.url));
            complete_population(m_population_page);
            return;
        }
        populate_document(Web::HTML::NavigationErrorPage {
                              .failed_url = m_result->failed_url.value_or(m_request.history_entry.url),
                              .message = error->value_or("Unknown error"_utf16),
                          },
            IsNavigationFailure::Yes);
        return;
    }
    auto blocked = check_whether_the_response_creates_its_document(navigable, navigation_response_violation_reporter(navigable));
    if (!m_population_completion_steps || !m_navigable)
        return;
    if (blocked.has_value()) {
        populate_document(blocked.release_value(), IsNavigationFailure::Yes);
        return;
    }

    auto const& response = *m_result->navigation_params.get<NavigationParams>().response;
    // 5.5. Otherwise, if navigationParams's response has a `Content-Disposition` header specifying the attachment
    //      disposition type:
    if (HTTP::parse_content_disposition(*response.header_list()).is_attachment) {
        did_decide_response_handling(Web::HTML::NavigationResponseHandledAsADownload {});
        return;
    }

    // 5.6. Otherwise, if navigationParams's response's status is not 204 and is not 205, then set entry's document
    //      state's document to the result of loading a document given navigationParams, sourceSnapshotParams, and
    //      entry's document state's initiator origin.
    if (response.status() != 204 && response.status() != 205) {
        load_document();
        return;
    }
    finish_response_without_body(nullptr);
    complete_population(m_population_page);
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#process-a-navigate-url-scheme
void NavigationLoader::attempt_to_create_a_non_fetch_scheme_document(URL::URL const& url, URL::Origin const& initiator_origin)
{
    // 1. Let url be navigationParams's URL.
    // 2. Let navigable be navigationParams's navigable.
    // NB: The caller passes url, and this loader holds navigable.

    // 3. If url is to be handled using a mechanism that does not affect navigable, e.g., because url's scheme is
    //    handled externally:
    //    1. Hand-off to external software given url, navigable, navigationParams's target snapshot sandboxing flags,
    //       navigationParams's source snapshot has transient activation, and navigationParams's initiator origin.
    hand_off_to_external_software(url, initiator_origin);

    //    2. Return null.
    // INTEROP: Report a navigation that handed off without a document as failed so BiDi waiters can finish.
    report_navigation_failed(url);

    // FIXME: 4. Handle url by displaying some sort of inline content, e.g., an error message because the specified
    //           scheme is not one of the supported protocols, or an inline prompt to allow the user to select a
    //           registered handler for the given scheme. Return the result of displaying the inline content given
    //           navigable, navigationParams's id, navigationParams's navigation timing type, and navigationParams's
    //           user involvement.
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#hand-off-to-external-software
void NavigationLoader::hand_off_to_external_software(URL::URL const& url, URL::Origin const& initiator_origin)
{
    auto const sandboxing_flags = m_request.target_snapshot_params.sandboxing_flags;
    auto source_snapshot_has_transient_activation = m_source_snapshot_has_transient_activation;

    // 1. If all of the following are true:
    //    - navigable is not a top-level traversable;
    //    - sandboxFlags has its sandboxed custom protocols navigation browsing context flag set; and
    //    - sandboxFlags has its sandboxed top-level navigation with user activation browsing context flag set, or
    //      hasTransientActivation is false,
    //    then return without invoking the external software package.
    if (!m_navigable->is_top_level_traversable()
        && has_flag(sandboxing_flags, Web::HTML::SandboxingFlagSet::SandboxedCustomProtocols)
        && (has_flag(sandboxing_flags, Web::HTML::SandboxingFlagSet::SandboxedTopLevelNavigationWithUserActivation) || !source_snapshot_has_transient_activation))
        return;

    // 2. Perform the appropriate handoff of resource while attempting to mitigate the risk that this is an attempt to
    //    exploit the target software. For example, user agents could prompt the user to confirm that initiatorOrigin
    //    is to be allowed to invoke the external software in question. In particular, if hasTransientActivation is
    //    false, then the user agent should not invoke the external software package without prior user confirmation.
    // AD-HOC: The launch policy also checks whether the activation is still live.
    auto has_transient_activation = source_snapshot_has_transient_activation && page_has_transient_activation(*m_source_page_id);
    if (m_population_page->is_open())
        m_population_page->handle_external_url_from_navigation(url, initiator_origin, has_transient_activation);
}

void NavigationLoader::report_navigation_failed(URL::URL const& url)
{
    m_has_reported_navigation_failed = true;
    if (auto* bidi = WebDriverBiDi::the(); bidi && m_navigable) {
        bidi->navigation_failed(*m_navigable, { .id = m_request.navigation_id, .status = WebDriverBiDi::NavigationStatusType::Canceled, .url = url });
    }
}

void NavigationLoader::load_document()
{
    auto handling = document_loading_result({});
    auto const* bytes_to_read = handling.get_pointer<ResponseBodyBytesToRead>();
    if (!bytes_to_read) {
        did_decide_response_handling(handling.get<Web::HTML::NavigationResponseHandling>());
        return;
    }

    set_is_waiting_for_response_body(true);
    if (auto body = result().navigation_params.get<NavigationParams>().service_worker_response_body) {
        body->read_prefix(bytes_to_read->byte_count, [weak_this = make_weak_ptr()](Optional<ReadonlyBytes> prefix) {
            auto self = weak_this.strong_ref();
            if (!self || !self->m_population_completion_steps)
                return;
            if (!prefix.has_value() || !self->navigation_response_is_current()) {
                self->end_population_before_deciding_response_handling();
                return;
            }
            auto handling = self->document_loading_result(*prefix).get<Web::HTML::NavigationResponseHandling>();
            self->did_decide_response_handling(move(handling));
        });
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
        if (!prefix.bytes.has_value() || !self->navigation_response_is_current()) {
            self->end_population_before_deciding_response_handling();
            return;
        }
        auto handling = self->document_loading_result(prefix.bytes->bytes()).get<Web::HTML::NavigationResponseHandling>();
        self->did_decide_response_handling(move(handling), prefix.timing_info.has_value() ? &*prefix.timing_info : nullptr);
    });
    prefix->when_rejected([weak_this = make_weak_ptr()](Error&) {
        if (auto self = weak_this.strong_ref(); self && self->m_population_completion_steps)
            self->end_population_before_deciding_response_handling();
    });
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
    if (m_is_waiting_for_response_body)
        set_is_waiting_for_response_body(false);

    handling.visit(
        [&](Web::HTML::NavigationResponseHandledAsADownload) {
            // 5.5.5.1. Handle as a download navigationParams's response with navigable and navigationId.
            // NB: Loading a document of an unknown type also hands its response off as a download.
            auto& population_page = *m_population_page;
            if (population_page.is_open())
                population_page.handle_navigation_response_as_a_download(*this);
            release_response_body();
            m_result->navigation_params.get<NavigationParams>().response_body = Empty {};
            m_result->navigation_params.get<NavigationParams>().service_worker_response_body = nullptr;
            complete_population(population_page);
        },
        [&](Web::HTML::NavigationResponseCreatesAnHTTPErrorPage error_page_reason) {
            auto& params = m_result->navigation_params.get<NavigationParams>();
            auto const& response = *params.response;
            auto error_page = Web::HTML::NavigationErrorPage {
                .failed_url = response.url().value(),
                .message = Utf16String::formatted("HTTP error: {} {}", response.status(), response.status_message()),
            };
            // NB: The body of a response that is not displayed is not read to its end, so its size is not known.
            finish_response_without_body(empty_body_timing, error_page_reason.response_is_empty ? Optional<StringView> {} : "The response is not displayed"sv);
            params.response_body = Empty {};
            params.service_worker_response_body = nullptr;
            if (!m_population_completion_steps || !m_navigable)
                return;
            populate_document(move(error_page), IsNavigationFailure::No);
        },
        [&](Web::HTML::NavigationResponseLoadsADocument& document_type) {
            populate_document(move(document_type), IsNavigationFailure::No);
        },
        [](Empty) {
            VERIFY_NOT_REACHED();
        });
}

static bool is_same_host_or_subdomain(StringView host, StringView parent)
{
    if (host == parent)
        return true;
    return host.length() > parent.length() && host.ends_with(parent) && host[host.length() - parent.length() - 1] == '.';
}

static Vector<URL::URL> favicon_redirect_sources(URL::URL const& requested_url, Vector<URL::URL> const& response_urls)
{
    Vector<URL::URL> sources;
    if (response_urls.is_empty())
        return sources;

    // Follow the response's redirects backward, stopping at the first unrelated host as Firefox Places does.
    for (size_t i = response_urls.size() - 1; i > 0; --i) {
        auto const& source = response_urls[i - 1];
        auto const& destination = response_urls[i];
        auto source_host = source.serialized_host();
        auto destination_host = destination.serialized_host();
        if (!Web::Fetch::Infrastructure::is_http_or_https_scheme(source.scheme())
            || !Web::Fetch::Infrastructure::is_http_or_https_scheme(destination.scheme())
            || source_host.is_empty() || destination_host.is_empty()
            || !(is_same_host_or_subdomain(source_host, destination_host) || is_same_host_or_subdomain(destination_host, source_host)))
            return sources;
        sources.append(source);
    }

    // Fetch can upgrade the first URL to HTTPS in place.
    if (requested_url.scheme() == "http"sv && response_urls.first().scheme() == "https"sv) {
        auto upgraded_url = requested_url;
        upgraded_url.set_scheme("https"sv);
        if (upgraded_url.equals(response_urls.first(), URL::ExcludeFragment::Yes))
            sources.append(requested_url);
    }
    return sources;
}

void NavigationLoader::populate_document(Web::HTML::NavigationDocumentContent content, IsNavigationFailure is_navigation_failure)
{
    auto& navigable = *m_navigable;
    if (is_navigation_failure == IsNavigationFailure::Yes && (!m_population_completion_steps || !m_navigable)) {
        report_navigation_failed(content.get<Web::HTML::NavigationErrorPage>().failed_url);
        return;
    }
    m_document_state = m_entry->document_state;
    auto document_to_place = choose_the_document(move(content), is_navigation_failure, m_document_state->initiator);
    auto placed_or_error = navigable.place_document(*m_document_state, document_to_place);
    if (!placed_or_error.is_error()) {
        m_populated_document = placed_or_error.value().document;
        if (!m_document_content->has<Web::HTML::NavigationResponseLoadsADocument>())
            m_populated_document->set_is_the_browsers_own();
        m_populated_document->set_page_cover_hold(move(m_page_cover_hold));
    }

    // Obtaining the page can replace the tab's process, whose change callbacks can cancel the population.
    if (!m_population_completion_steps) {
        abandon_populated_document();
        return;
    }
    if (placed_or_error.is_error()) {
        warnln("Unable to obtain a page to populate the navigation's document: {}", placed_or_error.error());
        complete_population(nullptr);
        return;
    }
    auto placed = placed_or_error.release_value();
    // The RequestServer keeps a connection pool per client. Keep the one that fetched the top-level
    // document alive so the next navigation in this tab can reuse its connections.
    if (placed.document->is_top_level() && m_response_body_client && m_response_body_client->sites().has_value())
        placed.document->set_navigation_client(m_response_body_client);
    if (placed.document->is_top_level() && !m_inline_document_params.has_value() && m_result->history_entry_updates.url.has_value()) {
        auto const& response = m_result->navigation_params.get<NavigationParams>().response;
        placed.document->set_favicon_redirect_sources(favicon_redirect_sources(m_requested_url, response->url_list()));
    }
    did_place_document(placed.document, move(placed.initialization));
    choose_page_to_populate(placed.host);
    hand_response_body_to_document_host();
}

void NavigationLoader::choose_page_to_populate(WebContentPage& page)
{
    m_page_to_populate = page;
}

RefPtr<CanonicalDocument> NavigationLoader::take_populated_document()
{
    return move(m_populated_document);
}

void NavigationLoader::hand_response_body_to_document_host()
{
    // Wait for the destination RequestServer to acknowledge the import before the page adopts it.
    move_response_body_to(m_page_to_populate->client().request_server_site_bindings(), [weak_this = make_weak_ptr()](bool succeeded) {
        if (!weak_this || !weak_this->m_population_completion_steps)
            return;
        if (!succeeded || !weak_this->navigation_response_is_current() || !weak_this->m_page_to_populate->is_open()) {
            weak_this->complete_population(nullptr);
            return;
        }
        weak_this->let_host_adopt_response_body(*weak_this->m_page_to_populate, [weak_this](bool designated) {
            if (weak_this)
                weak_this->complete_population(designated && weak_this->navigation_response_is_current() ? weak_this->m_page_to_populate : nullptr);
        });
    });
}

void NavigationLoader::complete_population(RefPtr<WebContentPage> page)
{
    if (!m_population_completion_steps)
        return;
    if (page && !page->is_open())
        page = nullptr;
    if (page)
        choose_page_to_populate(*page);
    else
        abandon_populated_document();
    NonnullRefPtr protector = *this;
    auto completion_steps = move(m_population_completion_steps);
    completion_steps(move(page));
    m_populated_document = nullptr;
}

void NavigationLoader::cancel()
{
    m_navigation_params_creation = nullptr;
    m_page_cover_hold = nullptr;
    if (!m_population_completion_steps)
        return;
    m_population_completion_steps = nullptr;
    abandon_populated_document();
}

void NavigationLoader::abandon_populated_document()
{
    auto document = move(m_populated_document);
    if (!document)
        return;
    document->set_page_cover_hold(nullptr);
    if (m_navigable)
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
Optional<Web::HTML::NavigationErrorPage> NavigationLoader::check_whether_the_response_creates_its_document(CanonicalNavigable const& navigable, NavigationResponseViolationReporter const& report_violation)
{
    auto* navigation_params = m_result->navigation_params.get_pointer<NavigationParams>();
    if (!navigation_params)
        return {};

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
        return {};

    // 5.4.4. If navigationParams is not null:
    //    1. Run the environment discarding steps for navigationParams's reserved environment.
    //    2. Invoke WebDriver BiDi navigation failed with navigable and a new WebDriver BiDi navigation status whose id
    //       is navigationId, status is "canceled", and url is navigationParams's response's URL.
    // NB: The reserved environment never reached an agent, and populate_document() reports the failure.
    auto error = blocked_with->to_utf8();
    report_webdriver_bidi_response_end(error.bytes_as_string_view());
    release_response_body();
    navigation_params->response_body = Empty {};
    navigation_params->service_worker_response_body = nullptr;
    return Web::HTML::NavigationErrorPage { .failed_url = response_url, .message = blocked_with.release_value() };
}

bool NavigationLoader::acquire_response_body_fetched_through(RefPtr<PartitionedRequestServerClient> client, RefPtr<Requests::Request> request, RefPtr<Web::Fetch::Infrastructure::Request const> navigation_request)
{
    VERIFY(m_result.has_value());
    VERIFY(!m_response_body_request);
    VERIFY(!m_completion_steps);

    auto const* body_handle = response_body_handle();
    if (!body_handle)
        return true;
    Requests::RequestTransferLeaseKey transfer_lease { body_handle->request_server_client_id, body_handle->request_server_request_id };
    if (!client || !request || !navigation_request || body_handle->request_server_client_id != client->client_id() || request->transfer_lease() != transfer_lease)
        return false;

    // The response lives in the RequestServer of the client that fetched it, which holds it until a host adopts it.
    auto request_server = RequestServerManager::the().instance_for_client(transfer_lease.source_client_id);
    if (!request_server)
        return false;
    m_response_body_client = move(client);
    m_response_body_request = move(request);
    m_response_body_request_server = request_server;
    m_response_body_transfer_lease = transfer_lease;
    m_navigation_request = move(navigation_request);
    return true;
}

Optional<NavigationLoader::ResponseBodyForDownload> NavigationLoader::response_body_for_a_download() const
{
    if (!m_response_body_request || !m_response_body_transfer_lease.has_value())
        return {};
    return ResponseBodyForDownload {
        .transfer_lease = *m_response_body_transfer_lease,
        .owner_client_id = m_response_body_request->request_server_client_id(),
        .request_context = DownloadRequestContext { *m_navigation_request },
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

    // A body that failed since the response was sniffed is an empty one.
    Web::HTML::NavigationDocumentResponseBody response_body;
    if (auto body = move(params.service_worker_response_body))
        response_body = body->take_for_document().value_or(ByteBuffer {});
    else
        response_body = move(params.response_body).downcast<Web::HTML::NavigationDocumentResponseBody>();
    auto holds_body = response_body.has<ByteBuffer>();
    return {
        .url_list = response.url_list(),
        .status = response.status(),
        .status_message = response.status_message(),
        .headers = response.header_list()->headers(),
        .timing_allow_passed = response.timing_allow_passed(),
        .cache_state = response.cache_state(),
        .redirect_taint = response.redirect_taint(),
        .body = move(response_body),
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
    auto& result = *m_result;
    Optional<Web::HTML::NavigationDocument> document;
    if (auto content = move(m_document_content); content.has_value()) {
        auto& params = m_inline_document_params.has_value() ? *m_inline_document_params : result.navigation_params.get<NavigationParams>();
        if (auto* viewer = content->get_pointer<Web::HTML::NavigationPDFViewer>()) {
            auto& pdf = result.navigation_params.get<NavigationParams>();
            *viewer = { take_response_for_document(pdf), timing_info_for_document(pdf) };
        }
        // NB: The error page for an HTTP error response stands in for the navigation's own document.
        document = Web::HTML::NavigationDocument {
            .navigation_id = m_has_reported_navigation_failed ? Optional<Utf16String> {} : m_request.navigation_id,
            .initialization = m_document_initialization.release_value(),
            .response = take_response_for_document(params),
            .fetch_timing_info = timing_info_for_document(params),
            .policy_container = params.policy_container->serialize(),
            .about_base_url = move(params.about_base_url),
            .content = content.release_value(),
        };
        if (m_populated_document)
            ExtensionContentScripts::add_to_document(*m_populated_document, document->initialization, m_document_state->initiator);
        if (m_response_body_request)
            m_response_body_was_handed_off = true;
        if (!document->content.has<Web::HTML::NavigationErrorPage>())
            m_handed_off_webdriver_bidi_response_end = take_webdriver_bidi_response_end();
    }
    return {
        .navigable_id = m_request.navigable_id,
        .navigation_id = m_request.navigation_id,
        .navigation_timing_type = m_request.navigation_timing_type,
        .history_handling = m_request.history_handling,
        .user_involvement = m_request.user_involvement,
        .document = move(document),
    };
}

void NavigationLoader::did_refuse_handoff_before_adopting_response_body()
{
    if (m_handed_off_webdriver_bidi_response_end.has_value())
        m_webdriver_bidi_response_end = m_handed_off_webdriver_bidi_response_end.release_value();
}

void NavigationLoader::reclaim_response_body_after_failed_handoff()
{
    if (!m_response_body_was_handed_off)
        return;
    m_response_body_was_handed_off = false;
    release_response_body();
}

bool NavigationLoader::was_redirected() const
{
    auto const* params = m_result.has_value() ? m_result->navigation_params.get_pointer<NavigationParams>() : nullptr;
    return params && params->request && params->request->redirect_count() != 0;
}

NavigationPopulationResult const& NavigationLoader::result() const
{
    VERIFY(m_result.has_value());
    return *m_result;
}

void NavigationLoader::did_place_document(CanonicalDocument const& document, Web::HTML::DocumentInitialization initialization)
{
    VERIFY(m_result.has_value());
    m_document_initialization = move(initialization);
    if (auto top_level_origin = document.top_level_origin(); top_level_origin.has_value())
        m_top_level_site = URL::Site::serialize_for_partitioning(*top_level_origin);

    auto* navigation_params = m_result->navigation_params.get_pointer<NavigationParams>();

    // 5.2. Let saveExtraDocumentState be true.
    // 5.4.3. Set saveExtraDocumentState to false.
    // NB: The UA error page for an HTTP error response also skips saving the document's origin and policy.
    auto save_extra_document_state = !m_document_content->has<Web::HTML::NavigationErrorPage>();

    // 5.7. If entry's document state's document is not null:
    // 1. Set entry's document state's ever populated to true.
    auto& updates = m_result->history_entry_updates;
    updates.ever_populated = true;

    // 2. If saveExtraDocumentState is true:
    if (save_extra_document_state) {
        // 1. Let document be entry's document state's document.
        // 2. Set entry's document state's origin to document's origin.
        updates.origin = document.origin();

        // 3. If document's URL requires storing the policy container in history:
        if (Web::HTML::url_requires_storing_the_policy_container_in_history(document.creation_url())) {
            // 1. Assert: navigationParams is a navigation params (i.e., neither null nor a non-fetch scheme navigation params).
            VERIFY(navigation_params);

            // 2. Set entry's document state's history policy container to navigationParams's policy container.
            updates.history_policy_container = navigation_params->policy_container->serialize();
        }
    }

    // 3. If entry's document state's request referrer is "client", and navigationParams is a navigation params
    //    (i.e., neither null nor a non-fetch scheme navigation params):
    if (m_request.history_entry.document_state.request_referrer == Web::Fetch::Infrastructure::RequestReferrer::Client && navigation_params) {
        // 1. Assert: navigationParams's request is not null.
        // FIXME: The request can be null for a srcdoc resource.
        // 2. Set entry's document state's request referrer to navigationParams's request's referrer.
        if (navigation_params->request)
            updates.request_referrer = navigation_params->request->referrer();
    }

    // https://wicg.github.io/scroll-to-text-fragment/#restricting-the-text-fragment
    if (!m_inline_document_params.has_value() && navigation_params && navigation_params->request) {
        m_document_initialization->text_directive_user_activation |= m_request.user_involvement == Web::HTML::UserNavigationInvolvement::Activation
            || m_request.user_involvement == Web::HTML::UserNavigationInvolvement::BrowserUI;
    }
}

void NavigationLoader::finish_response_without_body(Requests::RequestTimingInfo const* timing_info, Optional<StringView> error)
{
    auto const* body_handle = response_body_handle();
    auto request_id = body_handle ? body_handle->devtools_request_id : Optional<u64> {};
    release_response_body();
    report_webdriver_bidi_response_end(error, timing_info);
    if (auto* view = m_population_page->view_if_exists(); view && request_id.has_value()) {
        Web::Fetch::Engine::Event::TransportActivity::RequestFinished finished {
            .total_size = 0,
            .timing_info = timing_info ? *timing_info : Requests::RequestTimingInfo {},
            .network_error = error.has_value() ? Requests::NetworkError::CanceledByEmbedder : Optional<Requests::NetworkError> {},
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
