/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Fetching/RemoteClientContext.h>
#include <LibFetch/Fetch/Infrastructure/ClientContextSnapshot.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/HTML/Scripting/RemoteEnvironmentSettings.h>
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

NonnullRefPtr<SharedWorkerScriptFetch> SharedWorkerScriptFetch::start(BrowsingSession& session, WebWorkerClient& worker, NonnullRefPtr<Web::Fetch::Infrastructure::Request> request, Callbacks callbacks)
{
    using Request = Web::Fetch::Infrastructure::Request;

    auto const& inside_settings = *worker.inside_settings();
    auto const& fetch_client = request->client()->get<NonnullRefPtr<Web::HTML::RemoteEnvironmentSettings const>>();

    // AD-HOC: Nothing prompts the user for a request of a worker's script.
    request->set_traversable_for_user_prompts(Request::TraversableForUserPrompts::NoTraversable);
    request->set_policy_container(Web::HTML::create_a_policy_container_from_serialized_policy_container(fetch_client->settings.policy_container));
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

void SharedWorkerScriptFetch::process_response_consume_body(NonnullRefPtr<Web::Fetch::Infrastructure::Response const> response, Optional<ByteBuffer> body_bytes)
{
    NonnullRefPtr protect = *this;
    auto steps = move(m_callbacks.process_response_consume_body);
    cancel();
    steps(move(response), move(body_bytes));
}

}
