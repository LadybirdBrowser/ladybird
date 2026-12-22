/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <WebContent/Worker/ServiceWorkerFetchConnection.h>
#include <WebContent/Worker/ServiceWorkerHost.h>

namespace WebWorker {

ServiceWorkerFetchConnection::ServiceWorkerFetchConnection(NonnullOwnPtr<IPC::Transport> transport, ServiceWorkerHost& host, Optional<Web::HTML::EnvironmentId> client, Optional<Web::HTML::EnvironmentId> script_request_client)
    : IPC::ConnectionFromClient<ServiceWorkerFetchClientEndpoint, ServiceWorkerFetchServerEndpoint>(*this, move(transport), 1)
    , m_host(host.make_weak_ptr())
    , m_client(move(client))
    , m_script_request_client(move(script_request_client))
{
}

ServiceWorkerFetchConnection::~ServiceWorkerFetchConnection() = default;

void ServiceWorkerFetchConnection::die()
{
    if (auto host = m_host.strong_ref())
        host->fetch_connection_closed(*this);
}

void ServiceWorkerFetchConnection::dispatch_fetch_event(u64 fetch_id, Web::ServiceWorker::FetchEventRequest request, IPC::Reply<Web::ServiceWorker::FetchEventOutcome, Optional<Web::ServiceWorker::FetchEventResponse>, Optional<IPC::ChannelEnd<ServiceWorkerResponseBodySinkEndpoint>>> reply)
{
    if (auto host = m_host.strong_ref())
        host->dispatch_fetch_event(*this, fetch_id, move(request), move(reply));
}

void ServiceWorkerFetchConnection::cancel_fetch(u64 fetch_id, Optional<ByteBuffer> serialized_abort_reason)
{
    if (auto host = m_host.strong_ref())
        host->cancel_fetch(*this, fetch_id, move(serialized_abort_reason));
}

void ServiceWorkerFetchConnection::navigation_preload_settled(u64 fetch_id, Optional<Web::ServiceWorker::FetchEventResponse> response, Optional<IPC::ChannelEnd<ServiceWorkerResponseBodySinkEndpoint>> body)
{
    if (auto host = m_host.strong_ref())
        host->navigation_preload_settled(*this, fetch_id, move(response), move(body));
}

}
