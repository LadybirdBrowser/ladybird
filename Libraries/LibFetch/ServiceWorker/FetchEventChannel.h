/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/Variant.h>
#include <AK/Weakable.h>
#include <LibFetch/Export.h>
#include <LibFetch/ServiceWorker/FetchEventTypes.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/ReplyScope.h>

class ServiceWorkerFetchClientEndpoint;
class ServiceWorkerResponseBodySinkEndpoint;

namespace Web::ServiceWorker {

struct FetchEventFallback { };
struct FetchEventNetworkError { };
struct FetchEventResponseWithBody {
    FetchEventResponse response;
    Optional<IPC::ChannelEnd<ServiceWorkerResponseBodySinkEndpoint>> body;
};
using FetchEventResult = Variant<FetchEventFallback, FetchEventNetworkError, FetchEventResponseWithBody>;

// The end of a channel to a service worker's process that fetch events are sent on. Every method runs on the loop the
// channel was created on.
class FETCH_API FetchEventChannel final
    : public RefCounted<FetchEventChannel>
    , public Weakable<FetchEventChannel> {
public:
    static ErrorOr<NonnullRefPtr<FetchEventChannel>> create(IPC::ChannelEnd<ServiceWorkerFetchClientEndpoint> const&);
    ~FetchEventChannel();

    [[nodiscard]] bool is_open() const;

    // A channel that closes before the event settles gives on_closed_before_settled the request. Without those steps,
    // it gives on_settled a network error.
    FetchEventId dispatch_fetch_event(FetchEventRequest, Function<void(FetchEventResult)> on_settled, Function<void(FetchEventRequest)> on_closed_before_settled = {});

    // The caller discards an answer that crosses the cancellation.
    void cancel_fetch(FetchEventId, Optional<ByteBuffer> serialized_abort_reason);

    // Settles the fetch event's preloadResponse, with no response for a network error. The event can have settled
    // already.
    void settle_navigation_preload(FetchEventId, Optional<FetchEventResponse>, Optional<IPC::ChannelEnd<ServiceWorkerResponseBodySinkEndpoint>> body);

    [[nodiscard]] bool has_pending_fetch_events() const { return !m_pending_fetch_events.is_empty(); }

    void close();

    // Runs after the steps of the fetch events that waited on the channel.
    Function<void()> on_close;

    Function<void(FetchEventId)> on_navigation_preload_unused;

private:
    class Connection;

    FetchEventChannel() = default;

    void fetch_event_settled(Function<void(FetchEventResult)>&, FetchEventOutcome, Optional<FetchEventResponse>, Optional<IPC::ChannelEnd<ServiceWorkerResponseBodySinkEndpoint>> body);
    void connection_closed();

    RefPtr<Connection> m_connection;
    IPC::ReplyScope m_pending_fetch_events;
    FetchEventId m_next_fetch_id { 0 };
};

}
