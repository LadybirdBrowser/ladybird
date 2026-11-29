/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <LibCore/Directory.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibHTTP/HeaderList.h>
#include <LibRequests/Request.h>
#include <LibRequests/RequestClient.h>
#include <LibRequests/RequestControlClient.h>
#include <LibThreading/ThreadPool.h>
#include <LibURL/Parser.h>
#include <LibURL/Site.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/MIME.h>
#include <LibWebCommon/Fetch/Infrastructure/URL.h>
#include <LibWebCommon/HTML/EmbedderPolicy.h>
#include <LibWebCommon/HTML/NavigationParamsDescriptor.h>
#include <LibWebCommon/Loader/FileResponseHeaders.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalBrowsingContextGroup.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/NavigationLoader.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/RequestServerSiteBindings.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WorkerAgentManager.h>

namespace WebView {

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#attempt-to-populate-the-history-entry's-document
// The document that the task queued by step 5 creates, if it creates one.
Optional<NavigationLoader::ResponseDocument> NavigationLoader::response_document() const
{
    auto const& navigation_params = result().navigation_params;

    // 3. If navigationParams is a non-fetch scheme navigation params:
    //    1. Set entry's document state's document to the result of running attempt to create a non-fetch scheme
    //       document given navigationParams.
    // NB: That hands the URL off to external software, which creates no document.
    if (navigation_params.has<Web::HTML::NonFetchSchemeNavigationParamsDescriptor>())
        return {};

    // 4. Otherwise, if any of the following are true:
    //    - navigationParams is null;
    //    [...]
    //    then:
    //    1. Set entry's document state's document to the result of creating a document for inline content that
    //       doesn't have a DOM, given navigable, null, navTimingType, and userInvolvement. The inline content
    //       should indicate to the user the sort of error that occurred.
    // NB: That document is created with the new opaque origin the result carries to the process creating it, a new
    //     opener policy enforcement result, and about:error as its URL.
    if (navigation_params.has<Web::HTML::NavigationParamsNullOrError>()) {
        auto origin = *result().inline_content_origin;
        return ResponseDocument {
            .is_inline_content = true,
            .coop_enforcement_result = { .url = URL::about_error(), .origin = origin, .opener_policy = {} },
            .response_url = URL::about_error(),
            .request_current_url = {},
            .origin = origin,
            .opener_policy = {},
            .embedder_policy = {},
            .final_sandboxing_flag_set = {},
            .environment_id = {},
            .document_id = {},
        };
    }

    auto const& fetched_navigation_params = navigation_params.get<Web::HTML::NavigationParamsDescriptor>();

    // FIXME: 5. Otherwise, if navigationParams's response has a `Content-Disposition` header specifying the
    //           attachment disposition type: [...]
    //        A download creates no document.

    // 6. Otherwise, if navigationParams's response's status is not 204 and is not 205, then set entry's
    //    document state's document to the result of loading a document given navigationParams,
    //    sourceSnapshotParams, and entry's document state's initiator origin.
    if (fetched_navigation_params.response.status == 204 || fetched_navigation_params.response.status == 205)
        return {};
    // https://html.spec.whatwg.org/multipage/document-lifecycle.html#initialise-the-document-object
    // 7.1. Let oacHeader be the result of getting a structured field value given `Origin-Agent-Cluster` and "item"
    //      from navigationParams's response's header list.
    auto header_list = HTTP::HeaderList::create(fetched_navigation_params.response.headers);
    auto oac_header = header_list->get_structured_field_value<HTTP::StructuredFields::Item>("Origin-Agent-Cluster"sv);

    // 7.2. Let requestsOAC be true if oacHeader is not null and oacHeader[0] is the boolean true; otherwise false.
    auto requests_oac = oac_header.has_value() && oac_header->bare_item.has<bool>() && oac_header->bare_item.get<bool>();

    return ResponseDocument {
        .is_inline_content = false,
        .coop_enforcement_result = fetched_navigation_params.coop_enforcement_result,
        // The COOP enforcement result still describes the source document until an opener policy is enforced.
        // Placement uses the response's final URL, including any redirects.
        .response_url = fetched_navigation_params.response.url_list.is_empty() ? m_request.history_entry.url : fetched_navigation_params.response.url_list.last(),
        .request_current_url = fetched_navigation_params.request.has_value() && !fetched_navigation_params.request->url_list.is_empty()
            ? Optional<URL::URL> { fetched_navigation_params.request->url_list.last() }
            : Optional<URL::URL> {},
        .origin = fetched_navigation_params.origin,
        .opener_policy = fetched_navigation_params.opener_policy,
        .embedder_policy = fetched_navigation_params.policy_container.embedder_policy,
        .final_sandboxing_flag_set = fetched_navigation_params.final_sandboxing_flag_set,
        .environment_id = fetched_navigation_params.reserved_environment.has_value() ? Optional<Web::HTML::EnvironmentId> { fetched_navigation_params.reserved_environment->id } : Optional<Web::HTML::EnvironmentId> {},
        .document_id = {},
        .permissions_policy = fetched_navigation_params.permissions_policy,
        .requests_oac = requests_oac,
    };
}

// NB: The process creating the document shows the response in the PDF viewer if its computed type is a PDF MIME type.
//     Sniffing in a browsing context computes one only if the supplied type is one, or is undefined or unknown.
bool NavigationLoader::response_may_be_shown_in_the_pdf_viewer() const
{
    auto const* navigation_params = result().navigation_params.get_pointer<Web::HTML::NavigationParamsDescriptor>();
    if (!navigation_params)
        return false;
    auto header_list = HTTP::HeaderList::create(navigation_params->response.headers);
    auto supplied_type = Web::Fetch::Infrastructure::extract_mime_type(header_list);
    return !supplied_type.has_value() || supplied_type->essence().is_one_of("application/pdf"sv, "text/pdf"sv, "unknown/unknown"sv, "application/unknown"sv);
}

static Web::HTML::NavigationResponseBodyHandle* response_body_handle(Web::HTML::NavigationPopulationResult& result)
{
    if (!result.navigation_params.has<Web::HTML::NavigationParamsDescriptor>())
        return nullptr;
    auto& response = result.navigation_params.get<Web::HTML::NavigationParamsDescriptor>().response;
    return response.body.get_pointer<Web::HTML::NavigationResponseBodyHandle>();
}

NavigationLoader::~NavigationLoader()
{
    release_response_body();
}

void NavigationLoader::did_finish_navigation_params_creation(Web::HTML::NavigationPopulationResult result)
{
    VERIFY(!m_result.has_value());
    VERIFY(!m_response_body_request);
    VERIFY(!m_completion_steps);

    Web::HTML::apply_navigation_population_result(m_request, result);
    m_result = move(result);
    m_result->inline_content_origin = URL::Origin::create_opaque();
}

// https://html.spec.whatwg.org/multipage/document-lifecycle.html#initialise-the-document-object
void NavigationLoader::create_the_permissions_policy(CanonicalNavigable const& navigable)
{
    auto* navigation_params = m_result->navigation_params.get_pointer<Web::HTML::NavigationParamsDescriptor>();
    if (!navigation_params)
        return;

    // 2. Let permissionsPolicy be the result of creating a permissions policy from a response given navigationParams's
    //    navigable's container, navigationParams's origin, and navigationParams's response.
    // NB: The UI process creates it here, from the response's headers, so that the process creating the document
    //     takes it with navigationParams.
    navigation_params->permissions_policy = navigable.create_a_permissions_policy_from_a_response(navigation_params->origin, HTTP::HeaderList::create(navigation_params->response.headers));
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
// NB: The UI process checks the response's adherence to its embedder policy, as it holds navigable's container
//     document.
void NavigationLoader::check_the_responses_adherence_to_its_embedder_policy(CanonicalNavigable const& navigable)
{
    auto* navigation_params = m_result->navigation_params.get_pointer<Web::HTML::NavigationParamsDescriptor>();
    if (!navigation_params)
        return;

    // 5. Queue a global task on the navigation and traversal task source, given navigable's active window, to run these
    //    steps:
    //    4. Otherwise, if any of the following are true:
    //       [...]
    //       - navigationParams's reserved environment is non-null and the result of checking a navigation response's
    //         adherence to its embedder policy given navigationParams's response, navigable, and navigationParams's
    //         policy container's embedder policy is false; or
    //       [...]
    //       then:
    //       1. Set entry's document state's document to the result of creating a document for inline content that
    //          doesn't have a DOM, given navigable, null, navTimingType, and userInvolvement. The inline content
    //          should indicate to the user the sort of error that occurred.
    // NB: The UI process checks this before the page that hosts the document queues the task, which creates that
    //     document for navigation params that are null.
    if (!navigation_params->reserved_environment.has_value()
        || check_a_navigation_responses_adherence_to_its_embedder_policy(navigable, navigation_params->policy_container.embedder_policy)) {
        return;
    }
    release_response_body();
    m_result->navigation_params = Web::HTML::NavigationParamsNullOrError { "Blocked by Cross-Origin-Embedder-Policy"_utf16 };
}

void NavigationLoader::acquire_response_body_fetched_through(RefPtr<NavigationRequestServerClient> client, Function<void(bool)> completion_steps)
{
    VERIFY(m_result.has_value());
    VERIFY(!m_response_body_request);
    VERIFY(!m_completion_steps);

    m_completion_steps = move(completion_steps);

    auto const* body_handle = response_body_handle(*m_result);
    if (auto const* navigation_params = m_result->navigation_params.get_pointer<Web::HTML::NavigationParamsDescriptor>(); navigation_params && !body_handle) {
        auto const& response_url = navigation_params->response.url_list.is_empty() ? m_request.history_entry.url : navigation_params->response.url_list.last();
        if (response_url.scheme() == "file"sv) {
            read_local_file_for_response();
            return;
        }
    }
    if (!body_handle) {
        did_acquire(true);
        return;
    }
    if (!client || body_handle->request_server_client_id != client->client_id()) {
        did_acquire(false);
        return;
    }
    m_response_body_client = move(client);
    adopt_response_body(*body_handle);
}

void NavigationLoader::adopt_response_body(Web::HTML::NavigationResponseBodyHandle const& body_handle)
{
    // The response lives in the RequestServer of the client that fetched it.
    auto owner_client_id = body_handle.request_server_client_id;
    auto request_server = RequestServerManager::the().instance_for_client(owner_client_id);
    if (!request_server) {
        did_acquire(false);
        return;
    }
    auto request = request_server->ui_client().adopt_request(owner_client_id, body_handle.request_server_request_id, Requests::RequestClient::TransferLease::Yes, owner_client_id);
    if (!request) {
        did_acquire(false);
        return;
    }
    m_response_body_request_server = request_server;
    m_response_body_transfer_lease = Requests::RequestTransferLeaseKey { body_handle.request_server_client_id, body_handle.request_server_request_id };

    request->set_body_delivery_paused(true);
    set_response_body_callbacks(*request);
    m_response_body_request = request;
}

// NB: The UI process reads the file off its main thread.
void NavigationLoader::read_local_file_for_response()
{
    if (m_may_read_local_file == MayReadLocalFile::No || m_requested_url.scheme() != "file"sv) {
        did_read_local_file_for_response(Error::from_errno(EACCES));
        return;
    }

    Threading::ThreadPool::the().submit([weak_this = make_weak_ptr(), path = m_requested_url.file_path(), event_loop = Core::EventLoop::current_weak()] mutable {
        auto read_local_file = [&] -> ErrorOr<LocalFile> {
            auto file = TRY(Core::File::adopt_fd(TRY(open_local_file_for_renderer(path)).take_fd(), Core::File::OpenMode::Read));
            if (TRY(Core::Directory::is_valid_directory(file->fd())))
                return Error::from_errno(EISDIR);
            auto stat = TRY(file->stat());
            return LocalFile { TRY(file->read_until_eof()), stat.st_mtime };
        };
        auto local_file = read_local_file();

        event_loop->deferred_invoke([weak_this = move(weak_this), local_file = move(local_file)] mutable {
            if (auto* loader = weak_this.ptr())
                loader->did_read_local_file_for_response(move(local_file));
        });
    });
}

void NavigationLoader::did_read_local_file_for_response(ErrorOr<LocalFile> local_file)
{
    if (!m_completion_steps)
        return;

    // NB: A file the UI process cannot read creates an error document, as a network error does.
    if (local_file.is_error()) {
        m_result->navigation_params = Web::HTML::NavigationParamsNullOrError { Utf16String::formatted("{}", local_file.error()) };
        did_acquire(true);
        return;
    }

    auto& response = m_result->navigation_params.get<Web::HTML::NavigationParamsDescriptor>().response;
    auto header_list = Web::response_headers_for_file(m_requested_url.file_path(), local_file.value().contents.size(), local_file.value().modified_time);
    response.headers = header_list->headers();
    response.body = move(local_file.value().contents);
    did_acquire(true);
}

// NB: The process that fetched a navigation's response reports the URLs it reached: the history entry's URL, and the
//     last URLs of the response's and the request's URL lists.
template<typename Callback>
static bool any_reported_url(URL::URL const& history_entry_url, Web::HTML::NavigationParamsDescriptor const* navigation_params, Callback const& callback)
{
    if (callback(history_entry_url))
        return true;
    if (!navigation_params)
        return false;
    if (!navigation_params->response.url_list.is_empty() && callback(navigation_params->response.url_list.last()))
        return true;
    return navigation_params->request.has_value() && !navigation_params->request->url_list.is_empty() && callback(navigation_params->request->url_list.last());
}

// NB: The process that fetched the response reports the URLs it reached, and they name the document, its origin, and
//     the process that hosts it. RequestServer follows no redirects, so the URL of the request it made for the response
//     is the response's URL. A navigation that reports another URL is made up: the document it would create could
//     place another site's response in a process of the fetching process's choosing. Such a navigation is canceled.
bool NavigationLoader::reported_urls_match_the_response_url(URL::URL const& response_url) const
{
    auto const* navigation_params = m_result->navigation_params.get_pointer<Web::HTML::NavigationParamsDescriptor>();
    // NB: RequestServer's URL is parsed from its serialization, and a URL the UI process gave a navigation need not be.
    return !any_reported_url(m_request.history_entry.url, navigation_params, [&](URL::URL const& url) {
        auto parsed_url = URL::Parser::basic_parse(url.serialize());
        return !parsed_url.has_value() || !parsed_url->equals(response_url, URL::ExcludeFragment::Yes);
    });
}

void NavigationLoader::set_response_body_callbacks(Requests::Request& request)
{
    auto weak_this = make_weak_ptr();
    request.set_unbuffered_request_callbacks(
        // NB: The request owns its callbacks, so it is alive while they run.
        [weak_this, &request](NonnullRefPtr<HTTP::HeaderList>, Optional<u32>, Optional<String> const&, Requests::CacheState) {
            auto* loader = weak_this.ptr();
            if (!loader)
                return;
            if (!request.response_url().has_value() || !loader->reported_urls_match_the_response_url(*request.response_url())) {
                loader->did_acquire(false);
                return;
            }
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
    if (auto* body_handle = response_body_handle(*m_result))
        body_handle->request_server_top_level_site = top_level_site;

    if (request_server.is_retired() || (m_response_body_request_server && m_response_body_request_server->is_retired())) {
        did_acquire(false);
        return;
    }
    if (!m_response_body_request || !m_response_body_request_server || m_response_body_request_server.ptr() == &request_server) {
        did_acquire(true);
        return;
    }

    auto* body_handle = response_body_handle(*m_result);
    if (!body_handle) {
        did_acquire(true);
        return;
    }

    auto exported = m_response_body_request_server->ui_client().export_request(*m_response_body_request);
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

void NavigationLoader::let_host_adopt_response_body(WebContentPage const& host, Function<void()> steps)
{
    VERIFY(m_result.has_value());
    VERIFY(!m_steps_after_adopter_designation);

    auto* host_process = host.routed_connection();
    m_response_body_host = host_process;

    // The host adopts the response through its client of the RequestServer that the body handle names.
    Optional<int> host_client_id;
    if (auto const* body_handle = response_body_handle(*m_result); body_handle && host_process)
        host_client_id = host_process->request_server_site_bindings().client_id_for(body_handle->request_server_top_level_site);
    if (!m_response_body_request || !m_response_body_request_server || m_response_body_request_server->is_retired() || !host_client_id.has_value()) {
        steps();
        return;
    }

    m_response_body_adopter_client_id = host_client_id;
    m_steps_after_adopter_designation = move(steps);
    auto designation = m_response_body_request_server->control_client().designate_request_adopter(*m_response_body_transfer_lease, *host_client_id);
    auto weak_this = make_weak_ptr();
    designation->when_resolved([weak_this](Empty) {
        if (auto* loader = weak_this.ptr())
            loader->did_designate_response_body_adopter();
    });
    designation->when_rejected([weak_this](Error&) {
        if (auto* loader = weak_this.ptr())
            loader->did_designate_response_body_adopter();
    });
}

void NavigationLoader::did_designate_response_body_adopter()
{
    if (auto steps = move(m_steps_after_adopter_designation))
        steps();
}

Web::HTML::NavigationPopulationResult NavigationLoader::take_result()
{
    VERIFY(m_result.has_value());
    if (m_response_body_request)
        m_response_body_was_handed_off = true;
    return m_result.release_value();
}

bool NavigationLoader::response_body_matches(int request_server_client_id, u64 request_server_request_id) const
{
    return m_response_body_transfer_lease == Requests::RequestTransferLeaseKey { request_server_client_id, request_server_request_id };
}

bool NavigationLoader::response_body_was_handed_to_another_process(WebContentClient const& process) const
{
    return m_response_body_host && m_response_body_host.ptr() != &process;
}

void NavigationLoader::reclaim_response_body_after_failed_handoff()
{
    if (!m_response_body_was_handed_off)
        return;
    m_response_body_was_handed_off = false;
    m_response_body_host = nullptr;
    m_response_body_adopter_client_id = {};
    release_response_body();
}

Web::HTML::NavigationPopulationResult const& NavigationLoader::result() const
{
    VERIFY(m_result.has_value());
    return *m_result;
}

// The document the result creates takes the UI process's id for it. The navigation params name its window's id, in
// their reserved environment if they have one, and the agent cluster of the agent the UI process obtained for it.
void NavigationLoader::set_document(CanonicalDocument const& document, CanonicalNavigable const& navigable)
{
    VERIFY(m_result.has_value());
    m_result->document_id = document.id();
    // NB: The process that created the navigation params has no say in the PDF viewer's origin.
    m_result->pdf_viewer_origin = response_may_be_shown_in_the_pdf_viewer() ? URL::Origin::create_opaque() : Optional<URL::Origin> {};
    if (auto top_level_origin = document.top_level_origin(); top_level_origin.has_value())
        m_top_level_site = URL::Site::serialize_for_partitioning(*top_level_origin);

    auto* navigation_params = m_result->navigation_params.get_pointer<Web::HTML::NavigationParamsDescriptor>();
    if (!navigation_params)
        return;
    auto const& window = document.relevant_global_object();
    if (navigation_params->reserved_environment.has_value())
        navigation_params->reserved_environment->id = window.relevant_settings_object().id();
    else
        navigation_params->environment_id = window.relevant_settings_object().id();
    navigation_params->agent_cluster_id = window.agent().agent_cluster_id();
    navigation_params->agent_cluster_is_origin_keyed = window.agent().agent_cluster_is_origin_keyed();
    navigation_params->agent_cluster_cross_origin_isolation_mode = window.agent().agent_cluster_cross_origin_isolation_mode();

    if (&document.browsing_context() != &navigable.active_browsing_context())
        navigation_params->new_browsing_context_group_id = document.browsing_context().group()->id();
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

}
