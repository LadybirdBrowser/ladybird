/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Fetching/RemoteClientContext.h>
#include <LibFetch/Fetch/Infrastructure/ClientContextSnapshot.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/HTML/Scripting/RemoteEnvironmentSettings.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/Statuses.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/FetchController.h>
#include <LibWebView/ServiceWorkerNavigationBody.h>
#include <LibWebView/SharedWorkerScriptFetch.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebWorkerClient.h>

namespace WebView {

static NonnullRefPtr<Web::Fetch::Infrastructure::ReservedClientContextSnapshot const> snapshot_reserved_client(CanonicalWorkerEnvironmentSettingsObject const& settings)
{
    using Context = Web::Fetch::Infrastructure::ReservedClientContext;

    return make_ref_counted<Web::Fetch::Infrastructure::ReservedClientContextSnapshot>(Context {
        .id = settings.id(),
        .environment = {
            .creation_url = *settings.creation_url(),
            .top_level_creation_url = settings.top_level_creation_url(),
            .top_level_origin = settings.top_level_origin(),
        },
        .is_secure_context = settings.is_secure_context() ? Context::IsSecureContext::Yes : Context::IsSecureContext::No,
        .kind = Web::Fetch::Infrastructure::SettingsObjectContext {
            .origin = settings.origin(),
            .has_cross_site_ancestor = settings.has_cross_site_ancestor() ? Web::Fetch::Infrastructure::HasCrossSiteAncestor::Yes : Web::Fetch::Infrastructure::HasCrossSiteAncestor::No,
        },
    });
}

// https://html.spec.whatwg.org/multipage/workers.html#run-a-worker
NonnullRefPtr<SharedWorkerScriptFetch> SharedWorkerScriptFetch::start(BrowsingSession& session, WebWorkerClient& worker, Script script, Web::HTML::SerializedEnvironmentSettingsObject const& outside_settings, Callbacks callbacks)
{
    using Request = Web::Fetch::Infrastructure::Request;

    auto const& inside_settings = *worker.inside_settings();

    // https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-classic-worker-script
    // 1. Let request be a new request whose URL is url, client is fetchClient, destination is destination, initiator
    //    type is "other", mode is "same-origin", credentials mode is "same-origin", parser metadata is
    //    "not-parser-inserted", and whose use-URL-credentials flag is set.
    auto fetch_client = Web::HTML::RemoteEnvironmentSettings::create(outside_settings);
    auto request = Request::create();
    request->set_url(move(script.url));
    request->set_client(fetch_client);
    request->set_destination(Request::Destination::SharedWorker);
    request->set_initiator_type(Request::InitiatorType::Other);
    request->set_mode(Request::Mode::SameOrigin);
    request->set_credentials_mode(Request::CredentialsMode::SameOrigin);
    request->set_parser_metadata(Request::ParserMetadata::NotParserInserted);
    request->set_use_url_credentials(true);

    // https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-single-module-script
    // 8. Let request be a new request whose URL is url, mode is "cors", referrer is referrer, and client is
    //    fetchClient.
    // 9. Set request's destination to the result of running the fetch destination from module type steps given
    //    destination and moduleType.
    // 10. If destination is "worker", "sharedworker", or "serviceworker", and isTopLevel is true, then set request's
    //     mode to "same-origin".
    // 11. Set request's initiator type to "script".
    // 12. Set up the module script request given request and options.
    if (script.worker_type == Web::HTML::WorkerType::Module) {
        request->set_initiator_type(Request::InitiatorType::Script);
        request->set_credentials_mode(static_cast<Request::CredentialsMode>(script.credentials));
        request->set_use_url_credentials(false);
    }

    // https://html.spec.whatwg.org/multipage/workers.html#run-a-worker
    // 2. Set request's reserved client to inside settings.
    request->set_reserved_client_snapshot(snapshot_reserved_client(inside_settings));

    // AD-HOC: Nothing prompts the user for a request of a worker's script.
    request->set_traversable_for_user_prompts(Request::TraversableForUserPrompts::NoTraversable);
    request->set_policy_container(Web::HTML::create_a_policy_container_from_serialized_policy_container(outside_settings.policy_container));
    request->set_client_snapshot(Web::Fetch::Fetching::snapshot_client_context(fetch_client));

    auto network_loader = NetworkLoader::create(session, nullptr, worker.may_read_local_files() ? MayReadLocalFile::Yes : MayReadLocalFile::No);
    auto hosted_extension = worker.host() ? worker.host()->hosted_extension() : nullptr;
    network_loader->set_extension_access({
        .scope = hosted_extension ? ExtensionNavigationAccess::Scope::OneExtension : ExtensionNavigationAccess::Scope::WebAccessibleResources,
        .extension_uuid = hosted_extension ? hosted_extension->uuid() : String {},
        .requester = { .origin = inside_settings.origin() },
        .tab_id = {},
        .frame = {},
        .is_private = worker.is_private(),
    });

    // 3. Fetch request with processResponseConsumeBody set to the following steps given response response and null,
    //    failure, or a byte sequence bodyBytes:
    auto script_fetch = adopt_ref(*new SharedWorkerScriptFetch(session, worker, move(callbacks)));
    auto weak_fetch = script_fetch->make_weak_ptr();
    auto process_response = [weak_fetch](auto response, auto body) {
        if (auto fetch = weak_fetch.strong_ref())
            fetch->process_response(move(response), move(body));
    };
    auto on_violation = [weak_fetch](auto violation) {
        if (auto fetch = weak_fetch.strong_ref())
            fetch->report_violation(violation);
    };
    auto handle_fetch = [weak_fetch](auto request, auto on_complete) {
        if (auto fetch = weak_fetch.strong_ref())
            fetch->handle_fetch(*request, move(on_complete));
    };
    script_fetch->m_fetch = WebView::fetch(session, move(request), move(network_loader), FetchController::ResponseBody::Delivered, FetchController::ManualRedirects::NotProcessed,
        {
            .process_response = move(process_response),
            .on_violation = move(on_violation),
            .on_transport_activity = {},
            .handle_fetch = move(handle_fetch),
        });
    return script_fetch;
}

SharedWorkerScriptFetch::SharedWorkerScriptFetch(BrowsingSession& session, WebWorkerClient& worker, Callbacks callbacks)
    : m_session(session.make_weak_ptr())
    , m_worker(worker)
    , m_callbacks(move(callbacks))
{
}

SharedWorkerScriptFetch::~SharedWorkerScriptFetch()
{
    cancel();
}

void SharedWorkerScriptFetch::cancel()
{
    if (m_cancelled)
        return;
    m_cancelled = true;

    if (auto session = m_session.strong_ref(); session && m_fetch_event.has_value())
        session->service_worker_registry->cancel_hub_fetch_event(*m_fetch_event);
    m_service_worker_response_body = nullptr;
    if (m_fetch)
        m_fetch->cancel();
}

void SharedWorkerScriptFetch::report_violation(Web::ContentSecurityPolicy::RequestViolation const& violation)
{
    auto const* remote_client = violation.reported_to.get_pointer<Web::ContentSecurityPolicy::RequestViolation::RemoteClient>();
    if (m_cancelled || !remote_client)
        return;
    m_callbacks.report_violation(remote_client->policy_index, violation.effective_directive.view().to_utf8_but_should_be_ported_to_utf16(), violation.resource);
}

// https://w3c.github.io/ServiceWorker/#on-fetch-request-algorithm
void SharedWorkerScriptFetch::handle_fetch(Web::Fetch::Infrastructure::Request const& request, Function<void(RefPtr<Web::Fetch::Infrastructure::Response>)> on_complete)
{
    auto session = m_session.strong_ref();
    auto const* inside_settings = m_worker->inside_settings();
    if (m_cancelled || !session || !inside_settings)
        return;

    m_service_worker_response_body = nullptr;
    m_fetch_event = session->service_worker_registry->handle_fetch_of_worker_script(*inside_settings, request, [weak_this = make_weak_ptr(), served_origin = request.current_url().origin(), on_complete = move(on_complete)](Web::ServiceWorker::FetchEventResult result) {
        auto self = weak_this.strong_ref();
        if (!self || self->m_cancelled)
            return;
        self->m_fetch_event = {};
        auto session = self->m_session.strong_ref();
        on_complete(response_from_fetch_event_result(result, served_origin, session ? session->blob_url_store.ptr() : nullptr, self->m_service_worker_response_body));
    });
}

void SharedWorkerScriptFetch::process_response(NonnullRefPtr<Web::Fetch::Infrastructure::Response const> response, Web::Fetch::Engine::LocalBodyPresentation body)
{
    if (m_cancelled)
        return;

    if (response->is_network_error()) {
        process_response_consume_body(move(response), {});
        return;
    }

    if (m_service_worker_response_body) {
        m_service_worker_response_body->read_to_end(
            [weak_this = make_weak_ptr(), response](ReadonlyBytes bytes) {
                auto self = weak_this.strong_ref();
                if (!self || self->m_cancelled)
                    return;
                auto& body_bytes = self->m_service_worker_response_body_bytes;
                if (bytes.size() > maximum_worker_script_size - body_bytes.size() || body_bytes.try_append(bytes).is_error())
                    self->process_response_consume_body(response, {});
            },
            [weak_this = make_weak_ptr(), response](bool succeeded) {
                auto self = weak_this.strong_ref();
                if (!self || self->m_cancelled)
                    return;
                self->process_response_consume_body(response, succeeded ? move(self->m_service_worker_response_body_bytes) : Optional<ByteBuffer> {});
            });
        return;
    }

    auto const& record = *response;
    read_delivered_body(record, body, maximum_worker_script_size, [weak_this = make_weak_ptr(), response = move(response)](Optional<ByteBuffer> body_bytes) mutable {
        auto self = weak_this.strong_ref();
        if (!self || self->m_cancelled)
            return;
        if (body_bytes.has_value())
            self->m_fetch->did_read_response_body(*response->unsafe_response());
        self->process_response_consume_body(move(response), move(body_bytes));
    });
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-classic-worker-script
void SharedWorkerScriptFetch::process_response_consume_body(NonnullRefPtr<Web::Fetch::Infrastructure::Response const> response, Optional<ByteBuffer> body_bytes)
{
    // 2. If either of the following conditions are met:
    //    - bodyBytes is null or failure; or
    //    - response's status is not an ok status,
    //    then run onComplete given null, and abort these steps.
    Optional<Web::HTML::WorkerScriptResponse> script_response;
    if (body_bytes.has_value() && Web::Fetch::Infrastructure::is_ok_status(response->unsafe_response()->status())) {
        // NB: The header list of the filtered response has no Set-Cookie header.
        script_response = Web::HTML::WorkerScriptResponse {
            .url = response->unsafe_response()->url().value_or({}),
            .status = response->unsafe_response()->status(),
            .header_list = response->header_list()->headers(),
            .body = body_bytes.release_value(),
        };
    }

    NonnullRefPtr protect = *this;
    auto on_complete = move(m_callbacks.on_complete);
    cancel();
    on_complete(move(script_response));
}

}
