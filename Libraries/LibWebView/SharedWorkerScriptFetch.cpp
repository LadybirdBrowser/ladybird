/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Engine/NetworkTransportHandle.h>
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
#include <LibWebView/RequestServerManager.h>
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
    script_fetch->m_fetch = WebView::fetch(session, move(request), move(network_loader), FetchController::ResponseBody::LeftAtSource, FetchController::ManualRedirects::NotProcessed,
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
    m_service_worker_response_body.clear();
    if (m_leased_request && m_leased_request->has_transfer_lease())
        m_leased_request->stop();
    m_leased_request = nullptr;
    if (auto fetch = move(m_fetch))
        fetch->cancel();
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

    m_service_worker_response_body.clear();
    m_fetch_event = session->service_worker_registry->handle_fetch_of_worker_script(*inside_settings, request, [weak_this = make_weak_ptr(), served_origin = request.current_url().origin(), on_complete = move(on_complete)](Web::ServiceWorker::FetchEventResult result) {
        auto self = weak_this.strong_ref();
        if (!self || self->m_cancelled)
            return;
        self->m_fetch_event = {};
        auto session = self->m_session.strong_ref();
        auto response = response_from_fetch_event_result(result, served_origin, session ? session->blob_url_store.ptr() : nullptr);
        if (auto* response_with_body = result.get_pointer<Web::ServiceWorker::FetchEventResponseWithBody>())
            self->m_service_worker_response_body = move(response_with_body->body);
        on_complete(move(response));
    });
}

void SharedWorkerScriptFetch::process_response(NonnullRefPtr<Web::Fetch::Infrastructure::Response const> response, Web::Fetch::Engine::LocalBodyPresentation body)
{
    if (m_cancelled)
        return;

    auto const& transport = response->network_transport();
    if (transport.has_value() && transport->handle->transfer_lease().has_value())
        m_leased_request = transport->handle->request();

    auto status = response->unsafe_response()->status();
    if (response->is_network_error() || !Web::Fetch::Infrastructure::is_ok_status(status) || Web::Fetch::Infrastructure::is_null_body_status(status)) {
        process_response_consume_body(move(response), {});
        return;
    }

    if (m_service_worker_response_body.has_value()) {
        process_response_consume_body(move(response), m_service_worker_response_body.release_value());
        return;
    }

    if (m_leased_request) {
        auto lease = *m_leased_request->transfer_lease();
        auto site = network_isolation_top_level_site(*m_worker->inside_settings());
        auto client_id = m_worker->request_server_site_bindings().client_id_for(site);
        auto server = RequestServerManager::the().instance_for_client(lease.source_client_id);
        if (!server || server->is_retired() || !client_id.has_value() || RequestServerManager::the().instance_for_client(*client_id) != server) {
            process_response_consume_body(move(response), {});
            return;
        }

        Web::HTML::NavigationResponseBodyHandle handle {
            .request_server_client_id = lease.source_client_id,
            .request_server_request_id = lease.source_request_id,
            .request_server_top_level_site = move(site),
            .devtools_request_id = {},
        };
        auto designation = server->control_client().designate_request_adopter(lease, *client_id, Requests::RequestControlClient::BodyOnly::Yes);
        designation->when_resolved([weak_this = make_weak_ptr(), response, handle = move(handle)](Empty) mutable {
            if (auto self = weak_this.strong_ref(); self && !self->m_cancelled)
                self->process_response_consume_body(move(response), move(handle));
        });
        designation->when_rejected([weak_this = make_weak_ptr(), response](Error&) {
            if (auto self = weak_this.strong_ref(); self && !self->m_cancelled)
                self->process_response_consume_body(response, {});
        });
        return;
    }

    if (auto const& entry = m_fetch->blob_url_entry(); entry.has_value()) {
        auto data = entry->object.get<Web::FileAPI::SerializedBlobURLEntry::Blob>().data;
        m_fetch->did_read_response_body(*response->unsafe_response());
        if (auto* buffer = data.get_pointer<Core::AnonymousBuffer>()) {
            process_response_consume_body(move(response), IPC::BufferCopiedOnReceipt { move(*buffer) });
        } else {
            auto bytes = data.get<Core::ImmutableBytes>().copy_to_byte_buffer();
            if (bytes.is_error())
                process_response_consume_body(move(response), {});
            else
                process_response_consume_body(move(response), bytes.release_value());
        }
        return;
    }

    auto const& record = *response;
    read_delivered_body(record, body, maximum_worker_script_size, [weak_this = make_weak_ptr(), response = move(response)](Optional<ByteBuffer> body_bytes) mutable {
        auto self = weak_this.strong_ref();
        if (!self || self->m_cancelled)
            return;
        if (!body_bytes.has_value()) {
            self->process_response_consume_body(move(response), {});
            return;
        }
        self->m_fetch->did_read_response_body(*response->unsafe_response());
        Core::AnonymousBuffer buffer;
        if (!body_bytes->is_empty()) {
            auto allocation = Core::AnonymousBuffer::create_with_size(body_bytes->size());
            if (allocation.is_error()) {
                self->process_response_consume_body(move(response), {});
                return;
            }
            buffer = allocation.release_value();
            body_bytes->bytes().copy_to({ buffer.data<u8>(), buffer.size() });
        }
        self->process_response_consume_body(move(response), move(buffer));
    });
}

void SharedWorkerScriptFetch::process_response_consume_body(NonnullRefPtr<Web::Fetch::Infrastructure::Response const> response, Optional<Web::HTML::WorkerScriptBody> body_bytes)
{
    NonnullRefPtr protect = *this;
    auto steps = move(m_callbacks.process_response_consume_body);
    // The source request must live until RequestServer reports the transfer or the worker closes.
    if (!m_leased_request || !body_bytes.has_value())
        cancel();
    steps(move(response), move(body_bytes));
}

}
