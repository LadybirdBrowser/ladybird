/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibFetch/ServiceWorker/FetchEventChannel.h>
#include <LibFetch/ServiceWorker/ServiceWorkerFetchClientEndpoint.h>
#include <LibFetch/ServiceWorker/ServiceWorkerFetchServerEndpoint.h>
#include <LibIPC/ConnectionToServer.h>

namespace Web::ServiceWorker {

class FetchEventChannel::Connection final
    : public IPC::ConnectionToServer<ServiceWorkerFetchClientEndpoint, ServiceWorkerFetchServerEndpoint>
    , public ServiceWorkerFetchClientEndpoint {
    C_OBJECT_ABSTRACT(Connection);

public:
    Connection(NonnullOwnPtr<IPC::Transport> transport, FetchEventChannel& channel)
        : IPC::ConnectionToServer<ServiceWorkerFetchClientEndpoint, ServiceWorkerFetchServerEndpoint>(*this, move(transport))
        , m_channel(channel)
    {
    }

    void forget_channel() { m_channel = nullptr; }

private:
    virtual void die() override
    {
        if (auto channel = m_channel.strong_ref())
            channel->connection_closed();
    }

    virtual void fetch_event_settled(u64 fetch_id, FetchEventOutcome outcome, Optional<FetchEventResponse> response, Optional<IPC::TransportHandle> body) override
    {
        if (auto channel = m_channel.strong_ref())
            channel->fetch_event_settled(fetch_id, outcome, move(response), move(body));
    }

    virtual void navigation_preload_is_unused(u64 fetch_id) override
    {
        auto channel = m_channel.strong_ref();
        if (channel && channel->on_navigation_preload_unused)
            channel->on_navigation_preload_unused(fetch_id);
    }

    WeakPtr<FetchEventChannel> m_channel;
};

ErrorOr<NonnullRefPtr<FetchEventChannel>> FetchEventChannel::create(IPC::TransportHandle const& handle)
{
    auto transport = TRY(handle.create_transport());
    auto channel = adopt_ref(*new FetchEventChannel);
    channel->m_connection = adopt_ref(*new Connection(move(transport), channel));
    return channel;
}

FetchEventChannel::~FetchEventChannel()
{
    if (auto connection = move(m_connection)) {
        connection->forget_channel();
        connection->shutdown();
    }
}

bool FetchEventChannel::is_open() const
{
    return m_connection && m_connection->is_open();
}

FetchEventId FetchEventChannel::dispatch_fetch_event(FetchEventRequest request, Function<void(FetchEventResult)> on_settled, Function<void(FetchEventRequest)> on_closed_before_settled)
{
    auto fetch_id = ++m_next_fetch_id;
    if (!is_open()) {
        // The steps never run before this returns.
        Core::deferred_invoke([on_settled = move(on_settled)] { on_settled(FetchEventNetworkError {}); });
        return fetch_id;
    }
    Optional<FetchEventRequest> request_for_steps;
    if (on_closed_before_settled)
        request_for_steps = request;
    m_pending_fetch_events.set(fetch_id, PendingFetchEvent {
                                             .on_settled = move(on_settled),
                                             .on_closed_before_settled = move(on_closed_before_settled),
                                             .request = move(request_for_steps),
                                         });
    m_connection->async_dispatch_fetch_event(fetch_id, move(request));
    return fetch_id;
}

void FetchEventChannel::cancel_fetch(FetchEventId fetch_id, Optional<ByteBuffer> serialized_abort_reason)
{
    if (!m_pending_fetch_events.remove(fetch_id))
        return;
    if (is_open())
        m_connection->async_cancel_fetch(fetch_id, move(serialized_abort_reason));
}

void FetchEventChannel::settle_navigation_preload(FetchEventId fetch_id, Optional<FetchEventResponse> response, Optional<IPC::TransportHandle> body)
{
    if (is_open())
        m_connection->async_navigation_preload_settled(fetch_id, move(response), move(body));
}

void FetchEventChannel::close()
{
    if (m_connection)
        m_connection->shutdown();
}

// https://w3c.github.io/ServiceWorker/#create-fetch-event-and-dispatch
void FetchEventChannel::fetch_event_settled(FetchEventId fetch_id, FetchEventOutcome outcome, Optional<FetchEventResponse> response, Optional<IPC::TransportHandle> body)
{
    if (fetch_id == 0 || fetch_id > m_next_fetch_id) {
        misbehaved("The service worker's process settled a fetch event that it was not sent"sv);
        return;
    }
    auto pending = m_pending_fetch_events.take(fetch_id);

    // NB: A fetch event that was cancelled can still settle.
    if (!pending.has_value())
        return;
    auto on_settled = Optional<Function<void(FetchEventResult)>> { move(pending->on_settled) };
    NonnullRefPtr protect = *this;

    switch (outcome) {
    // 21.4. Return null.
    case FetchEventOutcome::Fallback:
        (*on_settled)(FetchEventFallback {});
        return;
    // 21.1.2. Return networkError.
    // 22.2. Return networkError.
    case FetchEventOutcome::NetworkError:
        (*on_settled)(FetchEventNetworkError {});
        return;
    // 24. Return response.
    case FetchEventOutcome::Response:
        break;
    }

    if (!response.has_value()) {
        (*on_settled)(FetchEventNetworkError {});
        misbehaved("The service worker's process settled a fetch event with a response it did not describe"sv);
        return;
    }
    (*on_settled)(FetchEventResponseWithBody { .response = response.release_value(), .body = move(body) });
}

// https://w3c.github.io/ServiceWorker/#create-fetch-event-and-dispatch
void FetchEventChannel::connection_closed()
{
    NonnullRefPtr protect = *this;

    // 17.4. If task is discarded, set handleFetchFailed to true.
    // NB: The service worker's process discards the tasks of its fetch events when the worker terminates, which closes
    //     the channel.
    // 22.2. Return networkError.
    // AD-HOC: Unless there are steps for a channel that closes before the event settles, which get the request instead.
    auto pending_fetch_events = move(m_pending_fetch_events);
    for (auto& [fetch_id, pending] : pending_fetch_events) {
        if (pending.on_closed_before_settled && pending.request.has_value())
            pending.on_closed_before_settled(pending.request.release_value());
        else
            pending.on_settled(FetchEventNetworkError {});
    }

    // NB: The connection is let go once it has closed.
    Core::deferred_invoke([connection = m_connection] { });
    if (auto steps = move(on_close))
        steps();
}

void FetchEventChannel::misbehaved(StringView reason)
{
    dbgln("A service worker's process misbehaved on a fetch event channel: {}", reason);
    close();
}

}
