/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/WeakPtr.h>
#include <LibFetch/ServiceWorker/FetchEventTypes.h>
#include <LibFetch/ServiceWorker/ServiceWorkerFetchClientEndpoint.h>
#include <LibFetch/ServiceWorker/ServiceWorkerFetchServerEndpoint.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/ConnectionFromClient.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <WebContent/Worker/Forward.h>

class ServiceWorkerResponseBodySinkEndpoint;

namespace WebWorker {

// The end, in a service worker's process, of a channel that carries the fetch events of one service worker client, or
// those of the navigations that the Hub fetches.
class ServiceWorkerFetchConnection final
    : public IPC::ConnectionFromClient<ServiceWorkerFetchClientEndpoint, ServiceWorkerFetchServerEndpoint> {
    C_OBJECT(ServiceWorkerFetchConnection);

public:
    virtual ~ServiceWorkerFetchConnection() override;

    Optional<Web::HTML::EnvironmentId> const& client() const { return m_client; }

    // The client of the request for the script of a client that is a worker.
    Optional<Web::HTML::EnvironmentId> const& script_request_client() const { return m_script_request_client; }

private:
    ServiceWorkerFetchConnection(NonnullOwnPtr<IPC::Transport>, ServiceWorkerHost&, Optional<Web::HTML::EnvironmentId> client, Optional<Web::HTML::EnvironmentId> script_request_client);

    virtual void die() override;

    virtual void dispatch_fetch_event(u64 fetch_id, Web::ServiceWorker::FetchEventRequest, IPC::Reply<Web::ServiceWorker::FetchEventOutcome, Optional<Web::ServiceWorker::FetchEventResponse>, Optional<IPC::ChannelEnd<ServiceWorkerResponseBodySinkEndpoint>>> reply) override;
    virtual void cancel_fetch(u64 fetch_id, Optional<ByteBuffer> serialized_abort_reason) override;
    virtual void navigation_preload_settled(u64 fetch_id, Optional<Web::ServiceWorker::FetchEventResponse>, Optional<IPC::ChannelEnd<ServiceWorkerResponseBodySinkEndpoint>> body) override;

    WeakPtr<ServiceWorkerHost> m_host;
    Optional<Web::HTML::EnvironmentId> m_client;
    Optional<Web::HTML::EnvironmentId> m_script_request_client;
};

}
