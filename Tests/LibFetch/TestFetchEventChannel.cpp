/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/ServiceWorker/FetchEventChannel.h>
#include <LibFetch/ServiceWorker/ServiceWorkerFetchClientEndpoint.h>
#include <LibFetch/ServiceWorker/ServiceWorkerFetchServerEndpoint.h>
#include <LibIPC/ConnectionFromClient.h>
#include <LibIPC/TransportHandle.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>

using namespace Web::ServiceWorker;

namespace {

// The service worker's end of a fetch event channel.
class FetchEventReceiver final
    : public IPC::ConnectionFromClient<ServiceWorkerFetchClientEndpoint, ServiceWorkerFetchServerEndpoint> {
    C_OBJECT_ABSTRACT(FetchEventReceiver);

public:
    explicit FetchEventReceiver(NonnullOwnPtr<IPC::Transport> transport)
        : IPC::ConnectionFromClient<ServiceWorkerFetchClientEndpoint, ServiceWorkerFetchServerEndpoint>(*this, move(transport), 1)
    {
    }

    Vector<u64> const& dispatched_fetch_ids() const { return m_dispatched_fetch_ids; }
    Vector<u64> const& cancelled_fetch_ids() const { return m_cancelled_fetch_ids; }
    bool sender_went_away() const { return m_sender_went_away; }

private:
    virtual void die() override { m_sender_went_away = true; }
    virtual void dispatch_fetch_event(u64 fetch_id, FetchEventRequest) override { m_dispatched_fetch_ids.append(fetch_id); }
    virtual void cancel_fetch(u64 fetch_id, Optional<ByteBuffer>) override { m_cancelled_fetch_ids.append(fetch_id); }
    virtual void navigation_preload_settled(u64, Optional<FetchEventResponse>, Optional<IPC::TransportHandle>) override { }

    Vector<u64> m_dispatched_fetch_ids;
    Vector<u64> m_cancelled_fetch_ids;
    bool m_sender_went_away { false };
};

struct ChannelAndReceiver {
    NonnullRefPtr<FetchEventChannel> channel;
    NonnullRefPtr<FetchEventReceiver> receiver;
};

// How each fetch event settled.
struct Settlements {
    Vector<StringView> outcomes;
};

}

static ChannelAndReceiver create_channel_and_receiver()
{
    auto handles = MUST(IPC::TransportHandle::create_pair());
    auto channel = MUST(FetchEventChannel::create(handles.first));
    auto receiver = adopt_ref(*new FetchEventReceiver(MUST(handles.second.create_transport())));
    return { move(channel), move(receiver) };
}

static bool spin_until(Function<bool()> condition)
{
    bool timed_out = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(10), [&] { timed_out = true; });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return condition() || timed_out; });
    return condition();
}

static FetchEventId dispatch_fetch_event(FetchEventChannel& channel, Settlements& settlements)
{
    auto request = Web::Fetch::Infrastructure::Request::create();
    request->set_url(URL::Parser::basic_parse("https://example.com/"sv).release_value());
    return channel.dispatch_fetch_event(describe_request(request), [&settlements](FetchEventResult result) {
        settlements.outcomes.append(result.visit(
            [](FetchEventFallback) { return "fallback"sv; },
            [](FetchEventNetworkError) { return "network error"sv; },
            [](FetchEventResponseWithBody const&) { return "response"sv; }));
    });
}

TEST_CASE(a_late_settle_of_a_cancelled_fetch_event_is_dropped)
{
    Core::EventLoop loop;
    auto [channel, receiver] = create_channel_and_receiver();
    Settlements settlements;
    auto cancelled = dispatch_fetch_event(*channel, settlements);
    channel->cancel_fetch(cancelled, {});
    EXPECT(spin_until([&] { return !receiver->cancelled_fetch_ids().is_empty(); }));

    receiver->async_fetch_event_settled(cancelled, FetchEventOutcome::Fallback, {}, {});
    auto next = dispatch_fetch_event(*channel, settlements);
    EXPECT(spin_until([&] { return receiver->dispatched_fetch_ids().size() == 2; }));
    receiver->async_fetch_event_settled(next, FetchEventOutcome::Fallback, {}, {});
    EXPECT(spin_until([&] { return !settlements.outcomes.is_empty(); }));

    EXPECT_EQ(settlements.outcomes, (Vector<StringView> { "fallback"sv }));
    EXPECT(channel->is_open());
}

TEST_CASE(a_settle_of_a_fetch_event_that_was_not_sent_closes_the_channel)
{
    Core::EventLoop loop;
    auto [channel, receiver] = create_channel_and_receiver();
    Settlements settlements;
    auto pending = dispatch_fetch_event(*channel, settlements);

    receiver->async_fetch_event_settled(pending + 1, FetchEventOutcome::Fallback, {}, {});
    EXPECT(spin_until([&] { return receiver->sender_went_away(); }));

    EXPECT(!channel->is_open());
    EXPECT_EQ(settlements.outcomes, (Vector<StringView> { "network error"sv }));
}
