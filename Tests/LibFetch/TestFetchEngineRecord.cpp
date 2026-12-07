/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibFetch/Fetch/Engine/FetchByteChannel.h>
#include <LibFetch/Fetch/Engine/FetchEngineRecord.h>
#include <LibFetch/Fetch/Engine/NetworkLoader.h>
#include <LibFetch/Fetch/Engine/NetworkTransportHandle.h>
#include <LibFetch/Fetch/Engine/WholeBodyRead.h>
#include <LibFetch/Fetch/Engine/WholeBodyTransport.h>
#include <LibFetch/Fetch/Fetching/EngineFetching.h>
#include <LibFetch/Fetch/Infrastructure/FetchControlBlock.h>
#include <LibFetch/Fetch/Infrastructure/FetchParams.h>
#include <LibFetch/Fetch/Infrastructure/FetchTimingInfo.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibIPC/Transport.h>
#include <LibRequests/RequestClient.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/Loader/LoaderConfigSnapshot.h>

using namespace Web::Fetch::Engine;

namespace {

struct FetchEnds : RefCounted<FetchEnds> {
    size_t count { 0 };
};

// Counts the ends of the fetch whose events it receives, and ignores every other event.
class EndCountingEventSink final : public EngineEventSink {
public:
    explicit EndCountingEventSink(RefPtr<FetchEnds> ends)
        : m_ends(move(ends))
    {
    }

    virtual void handle_event(EngineEvent event) override
    {
        if (event.has<Event::FetchEnded>() && m_ends)
            ++m_ends->count;
    }

private:
    RefPtr<FetchEnds> m_ends;
};

struct ReceivedEvents : RefCounted<ReceivedEvents> {
    Vector<StringView> events;
};

// Records the response deliveries and the end of the fetch whose events it receives, in the order they come.
class DeliveryAndEndRecordingEventSink final : public EngineEventSink {
public:
    explicit DeliveryAndEndRecordingEventSink(NonnullRefPtr<ReceivedEvents> received)
        : m_received(move(received))
    {
    }

    virtual void handle_event(EngineEvent event) override
    {
        if (event.has<Event::ResponseDelivery>())
            m_received->events.append("response delivery"sv);
        else if (event.has<Event::FetchEnded>())
            m_received->events.append("end of fetch"sv);
    }

private:
    NonnullRefPtr<ReceivedEvents> m_received;
};

struct MainFetchEndsAtDeliveries : RefCounted<MainFetchEndsAtDeliveries> {
    FetchEngineRecord* record { nullptr };
    Vector<bool> main_fetch_has_ended;
};

// Records, as each response delivery reaches it, whether main fetch of the record has ended.
class MainFetchEndRecordingEventSink final : public EngineEventSink {
public:
    explicit MainFetchEndRecordingEventSink(NonnullRefPtr<MainFetchEndsAtDeliveries> recorded)
        : m_recorded(move(recorded))
    {
    }

    virtual void handle_event(EngineEvent event) override
    {
        if (event.has<Event::ResponseDelivery>())
            m_recorded->main_fetch_has_ended.append(m_recorded->record->main_fetch_has_ended());
    }

private:
    NonnullRefPtr<MainFetchEndsAtDeliveries> m_recorded;
};

// Records misbehavior instead of dying, for calls that report it while they hold a reference to a record.
class MisbehaviorRecordingAgent final : public FetchEngineRecords::Agent {
public:
    explicit MisbehaviorRecordingAgent(Vector<ByteString>& misbehaviors)
        : m_misbehaviors(misbehaviors)
    {
    }

    virtual void misbehaved(StringView reason) override { m_misbehaviors.append(ByteString { reason }); }

private:
    Vector<ByteString>& m_misbehaviors;
};

class IgnoringProducerSink final : public FetchByteChannelProducerSink {
public:
    virtual void grant_credit(u64) override { }
    virtual void consumer_cancelled() override { }
};

// A RequestServer client whose RequestServer end of the connection is held, and never read.
struct ConnectedClient {
    NonnullRefPtr<Requests::RequestClient> client;
    IPC::TransportHandle request_server;
};

// Records its destruction, and loads nothing.
class DestructionRecordingNetworkLoader final : public NetworkLoader {
public:
    explicit DestructionRecordingNetworkLoader(bool& destroyed)
        : m_destroyed(destroyed)
    {
    }

    virtual ~DestructionRecordingNetworkLoader() override { m_destroyed = true; }

    virtual bool can_load() const override { return false; }
    virtual RefPtr<NetworkTransportHandle> load(NetworkLoadRequest&, OnHeadersReceived, OnDataReceived, OnCachedBodyAvailable, OnComplete, Requests::RequestClient::TransferLease) override { VERIFY_NOT_REACHED(); }

private:
    bool& m_destroyed;
};

struct TeardownReasons : RefCounted<TeardownReasons> {
    Vector<Requests::Request::TeardownReason> reasons;
};

// The transport of a request, and a delivery gate that holds a body for its navigation, with no transport attached.
struct NetworkTransportWithGate {
    NonnullRefPtr<NetworkTransportHandle> handle;
    NonnullRefPtr<TeardownReasons> teardowns;
    NonnullRefPtr<FetchBodyDeliveryGate> delivery_gate;
};

}

static NonnullRefPtr<FetchEngineRecord> start_fetch(FetchEngineRecords& records, u64 fetch_id, RefPtr<FetchEnds> ends = {})
{
    auto event_sink = make<EndCountingEventSink>(move(ends));
    return records.start(FetchId { fetch_id }, move(event_sink), NetworkActivityObservers::create()).release_nonnull();
}

static NonnullRefPtr<FetchEngineRecord> start_fetch_recording_events(FetchEngineRecords& records, u64 fetch_id, NonnullRefPtr<ReceivedEvents> received)
{
    auto event_sink = make<DeliveryAndEndRecordingEventSink>(move(received));
    return records.start(FetchId { fetch_id }, move(event_sink), NetworkActivityObservers::create()).release_nonnull();
}

// The delivery of a response without a body.
static Event::ResponseDelivery delivery()
{
    return {
        .response = Web::Fetch::Infrastructure::Response::create(),
        .body = NullBody {},
        .timing_seed = {},
        .manual_redirect = {},
    };
}

TEST_CASE(a_stop_of_a_fetch_stops_its_body_transport_and_leaves_that_of_its_cors_preflight)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto record = start_fetch(records, 1);
    auto transport = WholeBodyTransport::create();
    bool stopped = false;
    transport->set_on_stop([&] { stopped = true; });
    record->set_body_transport(transport);
    auto preflight_transport = WholeBodyTransport::create();
    bool preflight_stopped = false;
    preflight_transport->set_on_stop([&] { preflight_stopped = true; });
    record->set_cors_preflight_body_transport(preflight_transport);

    records.stop(FetchId { 1 });
    EXPECT(stopped);
    EXPECT(!preflight_stopped);

    record->stop_cors_preflight_body_transport();
    EXPECT(preflight_stopped);
}

TEST_CASE(a_stop_of_a_fetch_whose_record_is_gone_stops_nothing)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto ended_transport = WholeBodyTransport::create();
    bool ended_stopped = false;
    ended_transport->set_on_stop([&] { ended_stopped = true; });
    start_fetch(records, 1)->set_body_transport(ended_transport);
    auto record = start_fetch(records, 2);
    auto transport = WholeBodyTransport::create();
    bool stopped = false;
    transport->set_on_stop([&] { stopped = true; });
    record->set_body_transport(transport);

    records.stop(FetchId { 1 });
    EXPECT(!ended_stopped);
    EXPECT(!stopped);
}

static ConnectedClient connect_client()
{
    auto pair = MUST(IPC::Transport::create_paired());
    auto client = make_ref_counted<Requests::RequestClient>(move(pair.local), 1);
    return { move(client), move(pair.remote_handle) };
}

static NetworkTransportWithGate start_network_transport(Requests::RequestClient& client, Requests::RequestClient::TransferLease transfer_lease = Requests::RequestClient::TransferLease::No)
{
    auto url = URL::Parser::basic_parse("https://example.com/"sv);
    VERIFY(url.has_value());
    auto request = client.start_request("GET"sv, *url, HTTP::Cookie::SameSiteContext {}, {}, {}, HTTP::CacheMode::Default, HTTP::Cookie::IncludeCredentials::Yes, transfer_lease);
    VERIFY(request);

    auto handle = NetworkTransportHandle::create(request.release_nonnull());
    auto teardowns = make_ref_counted<TeardownReasons>();
    handle->set_on_teardown([teardowns](Requests::Request::TeardownReason reason) { teardowns->reasons.append(reason); });
    auto delivery_gate = FetchBodyDeliveryGate::create(FetchBodyDeliveryGate::NavigationHold::Held);
    delivery_gate->grant_credit(100);
    return { move(handle), move(teardowns), move(delivery_gate) };
}

static Command::TransportControl control_of(NetworkTransportHandle const& handle, Command::TransportControl::Operation operation)
{
    return { .transport_id = handle.id(), .operation = move(operation) };
}

TEST_CASE(a_transport_control_reaches_only_the_transport_with_its_id)
{
    Core::EventLoop event_loop;
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };

    // Request ids start again for each client, as for a client that replaces one whose RequestServer died.
    auto first_client = connect_client();
    auto second_client = connect_client();
    auto first = start_network_transport(*first_client.client);
    auto second = start_network_transport(*second_client.client);
    EXPECT_EQ(first.handle->request_id(), second.handle->request_id());
    EXPECT_NE(first.handle->id(), second.handle->id());
    records.add_network_transport(*second.handle, *second.delivery_gate);
    records.add_network_transport(*first.handle, *first.delivery_gate);

    records.control_network_transport(control_of(*second.handle, Command::TransportControl::ReleaseNavigationHold {}));
    EXPECT(second.delivery_gate->did_deliver(100) == FetchBodyDeliveryGate::DeliveryResult::Accepted);
    EXPECT(first.delivery_gate->did_deliver(1) == FetchBodyDeliveryGate::DeliveryResult::Rejected);

    records.control_network_transport(control_of(*first.handle, Command::TransportControl::ReleaseNavigationHold {}));
    EXPECT(first.delivery_gate->did_deliver(100) == FetchBodyDeliveryGate::DeliveryResult::Accepted);

    records.control_network_transport(control_of(*first.handle, Command::TransportControl::StopTransport {}));
    EXPECT(first.teardowns->reasons == (Vector<Requests::Request::TeardownReason> { Requests::Request::TeardownReason::Stopped }));
    EXPECT(second.teardowns->reasons.is_empty());
}

TEST_CASE(a_transport_control_of_a_network_transport_that_is_gone_does_nothing)
{
    Core::EventLoop event_loop;
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };

    auto connected = connect_client();
    auto delivery_gate = FetchBodyDeliveryGate::create(FetchBodyDeliveryGate::NavigationHold::Held);
    delivery_gate->grant_credit(100);
    Optional<Command::TransportControl> release_hold;
    {
        auto transport = start_network_transport(*connected.client);
        records.add_network_transport(*transport.handle, *delivery_gate);
        release_hold = control_of(*transport.handle, Command::TransportControl::ReleaseNavigationHold {});
    }

    // Adding enough of another client's transports forgets the one that is gone.
    auto other_client = connect_client();
    Vector<NetworkTransportWithGate> others;
    for (size_t i = 0; i < FetchEngineRecords::smallest_network_transport_count_to_sweep_at; ++i) {
        auto other = start_network_transport(*other_client.client);
        records.add_network_transport(*other.handle, *other.delivery_gate);
        others.append(move(other));
    }

    EXPECT_EQ(delivery_gate->ref_count(), 1u);
    records.control_network_transport(*release_hold);
    EXPECT(delivery_gate->did_deliver(1) == FetchBodyDeliveryGate::DeliveryResult::Rejected);
}

TEST_CASE(a_network_transport_that_outlives_its_records_is_stopped)
{
    Core::EventLoop event_loop;

    auto connected = connect_client();
    auto transport = start_network_transport(*connected.client, Requests::RequestClient::TransferLease::Yes);
    {
        FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
        records.add_network_transport(*transport.handle, *transport.delivery_gate);
    }

    EXPECT(transport.teardowns->reasons == (Vector<Requests::Request::TeardownReason> { Requests::Request::TeardownReason::Stopped }));
}

TEST_CASE(a_transport_control_of_a_request_the_engine_never_had_dies)
{
    Core::EventLoop event_loop;
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };

    auto connected = connect_client();
    auto transport = start_network_transport(*connected.client);
    records.add_network_transport(*transport.handle, *transport.delivery_gate);

    auto above = control_of(*transport.handle, Command::TransportControl::StopTransport {});
    above.transport_id = TransportId { transport.handle->id().value() + 1 };
    EXPECT_DEATH("Controlling a transport above every registered id", records.control_network_transport(above));

    auto zero = control_of(*transport.handle, Command::TransportControl::StopTransport {});
    zero.transport_id = TransportId { 0 };
    EXPECT_DEATH("Controlling transport zero", records.control_network_transport(zero));
}

TEST_CASE(a_start_of_a_fetch_out_of_fetch_id_order_dies)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto record = start_fetch(records, 2);

    EXPECT_DEATH("Starting a fetch with the id of the last fetch started", (void)start_fetch(records, 2));
    EXPECT_DEATH("Starting a fetch with an id below that of the last fetch started", (void)start_fetch(records, 1));
}

TEST_CASE(a_stop_of_a_fetch_the_engine_has_not_started_dies)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto record = start_fetch(records, 1);

    EXPECT_DEATH("Stopping a fetch with an id above that of the last fetch started", records.stop(FetchId { 2 }));
}

struct Answer {
    FetchId fetch_id;
    ContinuationId continuation_id;
    RedirectAnswer answer;
};

static Answer answer(u64 fetch_id, ContinuationId continuation_id, RedirectAnswer redirect_answer)
{
    return { FetchId { fetch_id }, continuation_id, redirect_answer };
}

static FetchEngineRecords::RedirectAnswerOutcome resolve_redirect(FetchEngineRecords& records, Answer const& answer)
{
    return records.resolve_redirect(answer.fetch_id, answer.continuation_id, answer.answer);
}

// The record of the fetch whose continuation the answer settled, or null for any other outcome.
static RefPtr<FetchEngineRecord> settled(FetchEngineRecords::RedirectAnswerOutcome outcome)
{
    if (auto* record = outcome.get_pointer<NonnullRefPtr<FetchEngineRecord>>())
        return *record;
    return {};
}

static bool was_dropped(FetchEngineRecords::RedirectAnswerOutcome const& outcome)
{
    return outcome.has<FetchEngineRecords::RedirectAnswerDropped>();
}

static bool has_lease(NetworkTransportWithGate const& transport)
{
    return transport.handle->transfer_lease().has_value();
}

// Opens the continuation of a manual redirect of the record's fetch, which stays open, and returns its id.
static ContinuationId open_continuation(FetchEngineRecord& record, NetworkTransportHandle* network_transport = nullptr)
{
    record.open_redirect_continuation(network_transport, Web::Fetch::Infrastructure::Response::create());
    return record.open_redirect_continuation_id().value();
}

// The record's fetch hands over a manual redirect whose response arrived through the transport, its body transport.
static ContinuationId hand_over_redirect(FetchEngineRecord& record, NetworkTransportWithGate& redirect)
{
    record.set_body_transport(*redirect.handle);
    auto continuation_id = open_continuation(record, redirect.handle.ptr());
    record.main_fetch_hands_over(delivery());
    return continuation_id;
}

TEST_CASE(an_abandoned_redirect_has_its_lease_released_and_its_request_stopped)
{
    Core::EventLoop event_loop;
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto record = start_fetch(records, 1);
    auto connected = connect_client();
    auto redirect = start_network_transport(*connected.client, Requests::RequestClient::TransferLease::Yes);
    auto continuation_id = hand_over_redirect(*record, redirect);
    EXPECT(has_lease(redirect));

    EXPECT_EQ(settled(resolve_redirect(records, answer(1, continuation_id, RedirectAnswer::Abandon))).ptr(), record.ptr());
    EXPECT(!has_lease(redirect));
    EXPECT(redirect.teardowns->reasons == (Vector<Requests::Request::TeardownReason> { Requests::Request::TeardownReason::Stopped }));
}

TEST_CASE(a_followed_redirect_has_its_lease_released_and_its_request_stopped)
{
    Core::EventLoop event_loop;
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto record = start_fetch(records, 1);
    auto connected = connect_client();
    auto redirect = start_network_transport(*connected.client, Requests::RequestClient::TransferLease::Yes);
    auto continuation_id = hand_over_redirect(*record, redirect);
    EXPECT(has_lease(redirect));

    EXPECT_EQ(settled(resolve_redirect(records, answer(1, continuation_id, RedirectAnswer::Follow))).ptr(), record.ptr());
    EXPECT(!has_lease(redirect));
    EXPECT(redirect.teardowns->reasons == (Vector<Requests::Request::TeardownReason> { Requests::Request::TeardownReason::Stopped }));
}

// The load of the redirect's response can end as its body transport stops.
TEST_CASE(a_followed_redirect_keeps_its_fetch_through_the_end_of_its_load)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto ends = make_ref_counted<FetchEnds>();
    auto record = start_fetch(records, 1, ends);
    auto load = record->start_load();
    auto transport = WholeBodyTransport::create();
    transport->set_on_stop([load] { load->end(); });
    record->set_body_transport(transport);
    auto continuation_id = open_continuation(*record);
    record->main_fetch_hands_over(delivery());

    EXPECT_EQ(settled(resolve_redirect(records, answer(1, continuation_id, RedirectAnswer::Follow))).ptr(), record.ptr());
    EXPECT(load->has_ended());
    EXPECT_EQ(ends->count, 0u);
}

TEST_CASE(a_redirect_accepted_as_final_keeps_its_request)
{
    Core::EventLoop event_loop;
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto record = start_fetch(records, 1);
    auto connected = connect_client();
    auto redirect = start_network_transport(*connected.client, Requests::RequestClient::TransferLease::Yes);
    auto continuation_id = hand_over_redirect(*record, redirect);

    EXPECT_EQ(settled(resolve_redirect(records, answer(1, continuation_id, RedirectAnswer::AcceptAsFinal))).ptr(), record.ptr());
    EXPECT(has_lease(redirect));
    EXPECT(redirect.teardowns->reasons.is_empty());

    // A stop of the fetch then stops the request as that of any other response it handed over.
    records.stop(FetchId { 1 });
    EXPECT(has_lease(redirect));
    EXPECT(redirect.teardowns->reasons == (Vector<Requests::Request::TeardownReason> { Requests::Request::TeardownReason::Stopped }));
}

TEST_CASE(a_followed_redirect_gives_its_record_to_the_next_hop)
{
    Core::EventLoop event_loop;
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto record = start_fetch(records, 1);
    auto connected = connect_client();
    auto redirect = start_network_transport(*connected.client, Requests::RequestClient::TransferLease::Yes);
    auto continuation_id = hand_over_redirect(*record, redirect);

    EXPECT_EQ(settled(resolve_redirect(records, answer(1, continuation_id, RedirectAnswer::Follow))).ptr(), record.ptr());

    // The next hop hands over a redirect of its own.
    auto next_redirect = start_network_transport(*connected.client, Requests::RequestClient::TransferLease::Yes);
    auto next_continuation_id = hand_over_redirect(*record, next_redirect);
    EXPECT_NE(next_continuation_id, continuation_id);
    EXPECT_EQ(settled(resolve_redirect(records, answer(1, next_continuation_id, RedirectAnswer::Follow))).ptr(), record.ptr());
}

TEST_CASE(a_stop_of_a_fetch_abandons_the_redirect_it_waits_on)
{
    Core::EventLoop event_loop;
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto record = start_fetch(records, 1);
    auto connected = connect_client();
    auto redirect = start_network_transport(*connected.client, Requests::RequestClient::TransferLease::Yes);
    auto continuation_id = hand_over_redirect(*record, redirect);

    records.stop(FetchId { 1 });
    EXPECT(!has_lease(redirect));
    EXPECT(redirect.teardowns->reasons == (Vector<Requests::Request::TeardownReason> { Requests::Request::TeardownReason::Stopped }));

    // The agent's task that follows the redirect before it heard of the stop gets no next hop.
    EXPECT(was_dropped(resolve_redirect(records, answer(1, continuation_id, RedirectAnswer::Follow))));
}

TEST_CASE(a_redirect_handed_over_after_a_stop_of_its_fetch_is_abandoned_at_once)
{
    Core::EventLoop event_loop;
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto record = start_fetch(records, 1);
    auto connected = connect_client();
    auto redirect = start_network_transport(*connected.client, Requests::RequestClient::TransferLease::Yes);
    record->set_body_transport(*redirect.handle);

    // The pipeline hands the redirect over once the stop has stopped its request.
    records.stop(FetchId { 1 });
    EXPECT(has_lease(redirect));
    record->open_redirect_continuation(redirect.handle.ptr(), Web::Fetch::Infrastructure::Response::create());
    EXPECT(!has_lease(redirect));
    EXPECT(!record->open_redirect_continuation_id().has_value());
}

TEST_CASE(an_answer_for_a_settled_redirect_or_an_ended_fetch_does_nothing)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto ended_continuation_id = open_continuation(*start_fetch(records, 1));
    EXPECT(was_dropped(resolve_redirect(records, answer(1, ended_continuation_id, RedirectAnswer::Follow))));

    auto record = start_fetch(records, 2);
    auto transport = WholeBodyTransport::create();
    bool stopped = false;
    transport->set_on_stop([&] { stopped = true; });
    record->set_body_transport(transport);
    auto continuation_id = open_continuation(*record);
    record->main_fetch_hands_over(delivery());
    EXPECT_EQ(settled(resolve_redirect(records, answer(2, continuation_id, RedirectAnswer::AcceptAsFinal))).ptr(), record.ptr());

    EXPECT(was_dropped(resolve_redirect(records, answer(2, continuation_id, RedirectAnswer::Abandon))));
    EXPECT(was_dropped(resolve_redirect(records, answer(2, continuation_id, RedirectAnswer::Follow))));
    EXPECT(!stopped);
}

TEST_CASE(an_answer_for_a_redirect_the_engine_never_offered_dies)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto record = start_fetch(records, 1);
    auto continuation_id = open_continuation(*record);

    auto above_every_offered = answer(1, ContinuationId { continuation_id.value() + 1 }, RedirectAnswer::Follow);
    EXPECT_DEATH("Answering a redirect with a continuation id above every one the engine offered", (void)resolve_redirect(records, above_every_offered));

    auto of_a_fetch_not_started = answer(2, continuation_id, RedirectAnswer::Follow);
    EXPECT_DEATH("Answering a redirect of a fetch with an id above that of the last fetch started", (void)resolve_redirect(records, of_a_fetch_not_started));
}

TEST_CASE(an_answer_to_a_redirect_main_fetch_has_not_handed_over_is_misbehavior)
{
    Vector<ByteString> misbehaviors;
    FetchEngineRecords records { make<MisbehaviorRecordingAgent>(misbehaviors) };
    auto record = start_fetch(records, 1);
    auto continuation_id = open_continuation(*record);

    EXPECT(resolve_redirect(records, answer(1, continuation_id, RedirectAnswer::Follow)).has<FetchEngineRecords::RedirectAnswerMisbehaved>());
    EXPECT(resolve_redirect(records, answer(1, continuation_id, RedirectAnswer::Abandon)).has<FetchEngineRecords::RedirectAnswerMisbehaved>());
    EXPECT_EQ(misbehaviors, (Vector<ByteString> { "The agent answered a redirect before it was handed over", "The agent answered a redirect before it was handed over" }));
}

TEST_CASE(a_fetch_ends_once_main_fetch_has_handed_over_and_its_loads_have_ended)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto ends = make_ref_counted<FetchEnds>();
    auto record = start_fetch(records, 1, ends);
    auto first_load = record->start_load();
    auto second_load = record->start_load();

    record->main_fetch_hands_over(delivery());
    first_load->end();
    EXPECT_EQ(ends->count, 0u);

    second_load->end();
    EXPECT_EQ(ends->count, 1u);

    // Nothing sends the end a second time.
    second_load->end();
    record->main_fetch_cannot_hand_over();
    EXPECT_EQ(ends->count, 1u);
}

TEST_CASE(a_fetch_whose_loads_have_ended_ends_at_its_handover_after_the_delivery)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto received = make_ref_counted<ReceivedEvents>();
    auto record = start_fetch_recording_events(records, 1, received);
    record->start_load()->end();
    EXPECT(received->events.is_empty());

    record->main_fetch_hands_over(delivery());
    EXPECT_EQ(received->events, (Vector<StringView> { "response delivery"sv, "end of fetch"sv }));
}

TEST_CASE(a_fetch_lets_its_network_loader_go_when_it_ends)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto record = start_fetch(records, 1);
    bool loader_destroyed = false;
    record->set_network_loader(adopt_ref(*new DestructionRecordingNetworkLoader(loader_destroyed)));
    auto load = record->start_load();

    record->main_fetch_hands_over(delivery());
    EXPECT(!loader_destroyed);

    load->end();
    EXPECT(record->has_ended());
    EXPECT(loader_destroyed);
}

TEST_CASE(main_fetch_has_ended_once_its_delivery_reaches_the_agent)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto recorded = make_ref_counted<MainFetchEndsAtDeliveries>();
    auto record = records.start(FetchId { 1 }, make<MainFetchEndRecordingEventSink>(recorded), NetworkActivityObservers::create()).release_nonnull();
    recorded->record = record.ptr();

    record->main_fetch_hands_over(delivery());
    EXPECT_EQ(recorded->main_fetch_has_ended, (Vector<bool> { true }));
}

TEST_CASE(a_fetch_ends_once_the_redirect_it_handed_over_is_settled)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto accepted_ends = make_ref_counted<FetchEnds>();
    auto abandoned_ends = make_ref_counted<FetchEnds>();
    auto stopped_ends = make_ref_counted<FetchEnds>();
    auto accepted = start_fetch(records, 1, accepted_ends);
    auto abandoned = start_fetch(records, 2, abandoned_ends);
    auto stopped = start_fetch(records, 3, stopped_ends);
    Vector<ContinuationId> continuation_ids;
    for (auto const& record : { accepted, abandoned, stopped }) {
        continuation_ids.append(open_continuation(*record));
        record->main_fetch_hands_over(delivery());
    }
    EXPECT_EQ(accepted_ends->count + abandoned_ends->count + stopped_ends->count, 0u);

    (void)resolve_redirect(records, answer(1, continuation_ids[0], RedirectAnswer::AcceptAsFinal));
    (void)resolve_redirect(records, answer(2, continuation_ids[1], RedirectAnswer::Abandon));
    records.stop(FetchId { 3 });
    EXPECT_EQ(accepted_ends->count, 1u);
    EXPECT_EQ(abandoned_ends->count, 1u);
    EXPECT_EQ(stopped_ends->count, 1u);
}

TEST_CASE(a_followed_redirect_keeps_its_fetch_until_the_next_hop_ends)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto ends = make_ref_counted<FetchEnds>();
    auto record = start_fetch(records, 1, ends);
    auto continuation_id = open_continuation(*record);
    record->main_fetch_hands_over(delivery());

    EXPECT_EQ(settled(resolve_redirect(records, answer(1, continuation_id, RedirectAnswer::Follow))).ptr(), record.ptr());
    auto next_hop_load = record->start_load();
    record->main_fetch_hands_over(delivery());
    EXPECT_EQ(ends->count, 0u);

    next_hop_load->end();
    EXPECT_EQ(ends->count, 1u);
}

TEST_CASE(main_fetch_that_can_no_longer_hand_over_ends_its_fetch)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto ends = make_ref_counted<FetchEnds>();
    auto record = start_fetch(records, 1, ends);
    auto load = record->start_load();
    record->main_fetch_cannot_hand_over();
    EXPECT_EQ(ends->count, 0u);

    load->end();
    EXPECT_EQ(ends->count, 1u);
}

// Main fetch reads a body to its end before it hands the response over, as it does to check the body's integrity. A read
// that cannot reach the end of the body hands a network error over in its place.
TEST_CASE(a_fetch_whose_body_main_fetch_reads_ends_once_the_read_hands_over)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto make_channel = [] { return FetchByteChannel::create({ .low = 16, .high = 64 }, adopt_ref(*new IgnoringProducerSink)); };
    Vector<StringView> outcomes;
    auto read_and_hand_over = [&outcomes](NonnullRefPtr<FetchEngineRecord> const& record, NonnullRefPtr<FetchByteChannel> const& channel) {
        read_whole_body(Web::Fetch::Infrastructure::ResponseBody { channel, {} }, [record, &outcomes](WholeBodyReadResult result) {
            outcomes.append(result.has<WholeBodyReadFailure>() ? "failure"sv : "bytes"sv);
            record->main_fetch_hands_over(delivery());
        });
    };

    // A body cancelled or transferred while its load runs.
    auto cancelled_ends = make_ref_counted<FetchEnds>();
    auto transferred_ends = make_ref_counted<FetchEnds>();
    auto cancelled = start_fetch(records, 1, cancelled_ends);
    auto transferred = start_fetch(records, 2, transferred_ends);
    auto cancelled_load = cancelled->start_load();
    auto transferred_load = transferred->start_load();
    auto cancelled_channel = make_channel();
    auto transferred_channel = make_channel();
    read_and_hand_over(cancelled, cancelled_channel);
    read_and_hand_over(transferred, transferred_channel);
    EXPECT(outcomes.is_empty());
    (void)cancelled_channel->cancel();
    (void)transferred_channel->transfer_out();
    EXPECT_EQ(outcomes, (Vector<StringView> { "failure"sv, "failure"sv }));
    EXPECT_EQ(cancelled_ends->count + transferred_ends->count, 0u);
    cancelled_load->end();
    transferred_load->end();
    EXPECT_EQ(cancelled_ends->count, 1u);
    EXPECT_EQ(transferred_ends->count, 1u);

    // A body cancelled before main fetch reads it, after its load has ended.
    auto cancelled_before_ends = make_ref_counted<FetchEnds>();
    auto cancelled_before = start_fetch(records, 3, cancelled_before_ends);
    cancelled_before->start_load()->end();
    EXPECT_EQ(cancelled_before_ends->count, 0u);
    auto cancelled_before_channel = make_channel();
    (void)cancelled_before_channel->cancel();
    read_and_hand_over(cancelled_before, cancelled_before_channel);
    EXPECT_EQ(outcomes.last(), "failure"sv);
    EXPECT_EQ(cancelled_before_ends->count, 1u);

    // A body that closes is read to its end.
    auto closed_ends = make_ref_counted<FetchEnds>();
    auto closed = start_fetch(records, 4, closed_ends);
    auto closed_load = closed->start_load();
    auto closed_channel = make_channel();
    read_and_hand_over(closed, closed_channel);
    (void)closed_channel->close();
    EXPECT_EQ(outcomes.last(), "bytes"sv);
    EXPECT_EQ(closed_ends->count, 0u);
    closed_load->end();
    EXPECT_EQ(closed_ends->count, 1u);
}

TEST_CASE(a_stop_during_the_read_of_the_body_main_fetch_reads_hands_its_failure_over)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto received = make_ref_counted<ReceivedEvents>();
    auto record = start_fetch_recording_events(records, 1, received);
    auto load = record->start_load();
    auto channel = FetchByteChannel::create({ .low = 16, .high = 64 }, adopt_ref(*new IgnoringProducerSink));
    auto transport = WholeBodyTransport::create();
    transport->set_on_stop([channel] { (void)channel->cancel(); });
    record->set_body_transport(transport);
    EXPECT_EQ(channel->write(MUST(Core::ImmutableBytes::copy("the start"sv.bytes()))), FetchByteChannel::WriteResult::Accepted);

    Vector<StringView> outcomes;
    read_whole_body(Web::Fetch::Infrastructure::ResponseBody { channel, {} }, [record, &outcomes](WholeBodyReadResult result) {
        outcomes.append(result.has<WholeBodyReadFailure>() ? "failure"sv : "bytes"sv);
        record->main_fetch_hands_over(delivery());
    });
    EXPECT(outcomes.is_empty());

    records.stop(FetchId { 1 });
    EXPECT_EQ(outcomes, (Vector<StringView> { "failure"sv }));
    EXPECT_EQ(received->events, (Vector<StringView> { "response delivery"sv }));

    load->end();
    EXPECT_EQ(received->events, (Vector<StringView> { "response delivery"sv, "end of fetch"sv }));
}

TEST_CASE(a_load_after_the_end_of_its_fetch_dies)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto record = start_fetch(records, 1);
    record->main_fetch_hands_over(delivery());

    EXPECT_DEATH("Starting a load of a fetch that has ended", (void)record->start_load());
}

TEST_CASE(a_handover_after_main_fetch_has_ended_delivers_nothing)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto received = make_ref_counted<ReceivedEvents>();
    auto record = start_fetch_recording_events(records, 1, received);
    record->main_fetch_cannot_hand_over();
    EXPECT(record->main_fetch_has_ended());
    EXPECT_EQ(received->events, (Vector<StringView> { "end of fetch"sv }));

    record->main_fetch_hands_over(delivery());
    EXPECT_EQ(received->events, (Vector<StringView> { "end of fetch"sv }));
}

// A preload's response, whose body is all its bytes.
static NonnullRefPtr<Web::Fetch::Infrastructure::Response> preloaded_response()
{
    auto response = Web::Fetch::Infrastructure::Response::create();
    response->set_body(Web::Fetch::Infrastructure::ResponseBody::from_bytes(Core::ImmutableBytes::adopt(MUST(ByteBuffer::copy("preloaded"sv.bytes())))));
    return response;
}

static void ignore_preload_response(RefPtr<Web::Fetch::Infrastructure::Response>)
{
}

TEST_CASE(a_resolved_preload_wait_ends_as_any_main_fetch_does)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto ends = make_ref_counted<FetchEnds>();
    auto record = start_fetch(records, 1, ends);
    record->wait_for_preload(ignore_preload_response);
    records.resolve_preload_wait(FetchId { 1 }, preloaded_response());
    EXPECT_EQ(ends->count, 0u);
    record->main_fetch_hands_over(delivery());
    EXPECT_EQ(ends->count, 1u);
}

TEST_CASE(a_resolved_preload_wait_resumes_main_fetch_with_the_response)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto record = start_fetch(records, 1);
    RefPtr<Web::Fetch::Infrastructure::Response> resumed_with;
    record->wait_for_preload([&](RefPtr<Web::Fetch::Infrastructure::Response> response) { resumed_with = move(response); });

    auto response = preloaded_response();
    records.resolve_preload_wait(FetchId { 1 }, response);
    EXPECT_EQ(resumed_with.ptr(), response.ptr());
    EXPECT(!record->main_fetch_has_ended());
}

TEST_CASE(a_preload_wait_resolved_for_a_cancelled_preload_resumes_main_fetch_with_null)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto record = start_fetch(records, 1);
    bool resumed_with_null = false;
    record->wait_for_preload([&](RefPtr<Web::Fetch::Infrastructure::Response> response) { resumed_with_null = !response; });

    records.resolve_preload_wait(FetchId { 1 }, nullptr);
    EXPECT(resumed_with_null);
    EXPECT(!record->main_fetch_has_ended());
}

TEST_CASE(a_fetch_stopped_while_main_fetch_waits_for_a_preload_ends_and_takes_no_response)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto ends = make_ref_counted<FetchEnds>();
    auto record = start_fetch(records, 1, ends);
    bool resumed = false;
    record->wait_for_preload([&](auto) { resumed = true; });

    records.stop(FetchId { 1 });
    EXPECT_EQ(ends->count, 1u);
    records.resolve_preload_wait(FetchId { 1 }, preloaded_response());
    EXPECT(!resumed);
}

TEST_CASE(a_preload_wait_resolved_before_main_fetch_waits_resumes_main_fetch_when_it_waits)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto record = start_fetch(records, 1);
    record->expect_preload_resolution();
    auto response = preloaded_response();
    records.resolve_preload_wait(FetchId { 1 }, response);

    RefPtr<Web::Fetch::Infrastructure::Response> resumed_with;
    record->wait_for_preload([&](RefPtr<Web::Fetch::Infrastructure::Response> response) { resumed_with = move(response); });
    EXPECT_EQ(resumed_with.ptr(), response.ptr());
}

TEST_CASE(a_preload_response_that_came_before_main_fetch_waited_goes_when_main_fetch_ends)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto record = start_fetch(records, 1);
    auto load = record->start_load();
    record->expect_preload_resolution();
    auto response = preloaded_response();
    records.resolve_preload_wait(FetchId { 1 }, response);

    record->main_fetch_hands_over(delivery());
    EXPECT(!record->has_ended());
    EXPECT_EQ(response->ref_count(), 1u);
}

TEST_CASE(a_preload_wait_of_a_main_fetch_that_never_waits_is_kept_until_the_fetch_ends)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto ends = make_ref_counted<FetchEnds>();
    auto record = start_fetch(records, 1, ends);
    record->expect_preload_resolution();
    records.resolve_preload_wait(FetchId { 1 }, nullptr);

    record->main_fetch_hands_over(delivery());
    EXPECT_EQ(ends->count, 1u);
    records.resolve_preload_wait(FetchId { 1 }, nullptr);
}

TEST_CASE(a_preload_wait_resolved_twice_or_for_a_fetch_not_started_is_misbehavior)
{
    Vector<ByteString> misbehaviors;
    FetchEngineRecords records { make<MisbehaviorRecordingAgent>(misbehaviors) };
    auto record = start_fetch(records, 1);
    record->wait_for_preload(ignore_preload_response);
    records.resolve_preload_wait(FetchId { 1 }, preloaded_response());
    records.resolve_preload_wait(FetchId { 1 }, preloaded_response());
    records.resolve_preload_wait(FetchId { 2 }, preloaded_response());

    EXPECT(!record->has_ended());
    EXPECT_EQ(misbehaviors, (Vector<ByteString> {
                                "The agent resolved a preload wait twice",
                                "The agent resolved a preload wait of a fetch it has not started",
                            }));
}

TEST_CASE(a_preload_wait_resolved_for_a_fetch_whose_main_fetch_waits_for_no_preload_is_misbehavior)
{
    Vector<ByteString> misbehaviors;
    FetchEngineRecords records { make<MisbehaviorRecordingAgent>(misbehaviors) };
    auto record = start_fetch(records, 1);
    records.resolve_preload_wait(FetchId { 1 }, preloaded_response());

    EXPECT(!record->has_ended());
    EXPECT_EQ(misbehaviors, (Vector<ByteString> { "The agent resolved a preload wait of a fetch whose main fetch waits for no preload" }));
}

TEST_CASE(a_preload_wait_resolved_with_a_body_that_is_not_all_its_bytes_is_misbehavior)
{
    Vector<ByteString> misbehaviors;
    FetchEngineRecords records { make<MisbehaviorRecordingAgent>(misbehaviors) };
    auto record = start_fetch(records, 1);
    bool resumed = false;
    record->wait_for_preload([&](auto) { resumed = true; });

    auto streamed = Web::Fetch::Infrastructure::Response::create();
    streamed->set_body(Web::Fetch::Infrastructure::ResponseBody { Web::Fetch::Infrastructure::ResponseBody::ReadThroughStream {}, {} });
    records.resolve_preload_wait(FetchId { 1 }, streamed);
    records.resolve_preload_wait(FetchId { 1 }, Web::Fetch::Infrastructure::Response::create());
    auto without_bytes = Web::Fetch::Infrastructure::Response::create();
    without_bytes->set_body(Web::Fetch::Infrastructure::ResponseBody { Core::ImmutableBytes {}, 0 });
    records.resolve_preload_wait(FetchId { 1 }, without_bytes);
    auto shorter = Web::Fetch::Infrastructure::Response::create();
    shorter->set_body(Web::Fetch::Infrastructure::ResponseBody { MUST(Core::ImmutableBytes::copy("preloaded"sv.bytes())), 20 });
    records.resolve_preload_wait(FetchId { 1 }, shorter);

    EXPECT(!resumed);
    EXPECT_EQ(misbehaviors, (Vector<ByteString> {
                                "The agent resolved a preload wait with a response whose body is not all its bytes",
                                "The agent resolved a preload wait with a response whose body is not all its bytes",
                                "The agent resolved a preload wait with a response whose body is not all its bytes",
                                "The agent resolved a preload wait with a response whose body is not all its bytes",
                            }));
}

TEST_CASE(a_preload_wait_resolved_with_an_empty_body_resumes_main_fetch_with_it)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto record = start_fetch(records, 1);
    RefPtr<Web::Fetch::Infrastructure::Response> resumed_with;
    record->wait_for_preload([&](auto response) { resumed_with = move(response); });

    auto empty = Web::Fetch::Infrastructure::Response::create();
    empty->set_body(Web::Fetch::Infrastructure::ResponseBody::from_bytes(MUST(Core::ImmutableBytes::copy({}))));
    records.resolve_preload_wait(FetchId { 1 }, empty);

    EXPECT_EQ(resumed_with.ptr(), empty.ptr());
}

TEST_CASE(a_handover_while_main_fetch_waits_for_a_preload_dies)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto record = start_fetch(records, 1);
    record->wait_for_preload(ignore_preload_response);

    EXPECT_DEATH("Handing a response over while main fetch waits for a preload", record->main_fetch_hands_over(delivery()));
}

namespace {

struct ReachedNetworkPhases : RefCounted<ReachedNetworkPhases> {
    Vector<Optional<ContinuationId>> interceptions;
};

// Records the interception each network phase event offers, and ignores every other event.
class NetworkPhaseRecordingEventSink final : public EngineEventSink {
public:
    explicit NetworkPhaseRecordingEventSink(NonnullRefPtr<ReachedNetworkPhases> reached)
        : m_reached(move(reached))
    {
    }

    virtual void handle_event(EngineEvent event) override
    {
        auto const* activity = event.get_pointer<Event::FetchNetworkActivity>();
        if (!activity)
            return;
        activity->activity.visit(
            [&](OneOf<Event::FetchNetworkActivity::BeforeRequestSent, Event::FetchNetworkActivity::ResponseStarted, Event::FetchNetworkActivity::AuthRequired> auto const& phase) { m_reached->interceptions.append(phase.interception); },
            [](auto const&) { });
    }

private:
    NonnullRefPtr<ReachedNetworkPhases> m_reached;
};

struct NetworkDecisions : RefCounted<NetworkDecisions> {
    Vector<NetworkDecision> decisions;
};

// Whether a record's fetch and what holds it have gone.
struct DestructionFlag : RefCounted<DestructionFlag> {
    explicit DestructionFlag(bool& destroyed)
        : m_destroyed(destroyed)
    {
    }
    ~DestructionFlag() { m_destroyed = true; }

private:
    bool& m_destroyed;
};

}

static NonnullRefPtr<NetworkActivityObservers> observers_intercepting(Vector<NetworkPhase> const& phases)
{
    auto observers = NetworkActivityObservers::create();
    observers->set_fetch_observation(true, phases);
    return observers;
}

static NonnullRefPtr<FetchEngineRecord> start_fetch_reaching_network_phases(FetchEngineRecords& records, u64 fetch_id, NonnullRefPtr<NetworkActivityObservers const> observers, NonnullRefPtr<ReachedNetworkPhases> reached)
{
    return records.start(FetchId { fetch_id }, make<NetworkPhaseRecordingEventSink>(move(reached)), move(observers)).release_nonnull();
}

static Event::FetchNetworkActivity network_phase_activity(NetworkPhase phase)
{
    Event::ObservedRequest request {
        .url = URL::Parser::basic_parse("https://example.com/"sv).release_value(),
        .method = "GET",
        .headers = {},
        .body_size = {},
        .destination = {},
        .initiator_type = {},
        .redirect_count = 0,
        .navigable_id = {},
        .navigation_id = {},
        .time_origin = {},
        .time_origin_timestamp = {},
        .timing_seed = {},
        .network_phases = {},
    };
    Event::FetchNetworkActivity::Activity activity = Event::FetchNetworkActivity::BeforeRequestSent {};
    if (phase == NetworkPhase::ResponseStarted)
        activity = Event::FetchNetworkActivity::ResponseStarted { .response = {}, .interception = {} };
    else if (phase == NetworkPhase::AuthRequired)
        activity = Event::FetchNetworkActivity::AuthRequired { .response = {}, .interception = {} };
    return { .cors_preflight_id = {}, .request = move(request), .activity = move(activity) };
}

// Has the record's fetch wait at the network phase if it can, and records each decision it continues with. Returns
// true if it waits.
static bool reach_network_phase(FetchEngineRecord& record, NetworkPhase phase, NonnullRefPtr<NetworkDecisions> decisions)
{
    if (!record.can_wait_at_network_phase(phase))
        return false;
    record.wait_at_network_phase(network_phase_activity(phase), [decisions](NetworkDecision decision) { decisions->decisions.append(move(decision)); });
    return true;
}

static Command::ResolveNetworkInterception interception_answer(u64 fetch_id, ContinuationId continuation_id, NetworkDecision decision)
{
    return { .fetch_id = FetchId { fetch_id }, .continuation_id = continuation_id, .decision = move(decision) };
}

TEST_CASE(a_fetch_cannot_wait_at_a_network_phase_the_agent_does_not_intercept)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto reached = make_ref_counted<ReachedNetworkPhases>();
    auto record = start_fetch_reaching_network_phases(records, 1, observers_intercepting({ NetworkPhase::ResponseStarted }), reached);

    EXPECT(!record->can_wait_at_network_phase(NetworkPhase::BeforeRequestSent));
    EXPECT(!record->can_wait_at_network_phase(NetworkPhase::AuthRequired));
    EXPECT(record->can_wait_at_network_phase(NetworkPhase::ResponseStarted));
}

TEST_CASE(a_fetch_nothing_observes_cannot_wait_at_a_network_phase)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto reached = make_ref_counted<ReachedNetworkPhases>();
    auto record = start_fetch_reaching_network_phases(records, 1, NetworkActivityObservers::create(), reached);

    for (auto phase : { NetworkPhase::BeforeRequestSent, NetworkPhase::ResponseStarted, NetworkPhase::AuthRequired })
        EXPECT(!record->can_wait_at_network_phase(phase));
}

TEST_CASE(a_network_interception_waits_for_the_agents_decision)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto reached = make_ref_counted<ReachedNetworkPhases>();
    auto record = start_fetch_reaching_network_phases(records, 1, observers_intercepting({ NetworkPhase::ResponseStarted }), reached);
    auto decisions = make_ref_counted<NetworkDecisions>();

    EXPECT(reach_network_phase(record, NetworkPhase::ResponseStarted, decisions));
    VERIFY(reached->interceptions.size() == 1 && reached->interceptions[0].has_value());
    EXPECT(decisions->decisions.is_empty());

    ModifyResponse modified;
    modified.status = 204;
    records.resolve_network_interception(interception_answer(1, *reached->interceptions[0], move(modified)));
    VERIFY(decisions->decisions.size() == 1);
    EXPECT_EQ(decisions->decisions[0].get<ModifyResponse>().status, 204u);

    // The interception is settled, so a second answer is dropped.
    records.resolve_network_interception(interception_answer(1, *reached->interceptions[0], ContinueFetch {}));
    EXPECT_EQ(decisions->decisions.size(), 1u);
}

TEST_CASE(a_stop_settles_a_network_interception_once_and_drops_a_later_answer)
{
    Vector<ByteString> misbehaviors;
    FetchEngineRecords records { make<MisbehaviorRecordingAgent>(misbehaviors) };
    auto reached = make_ref_counted<ReachedNetworkPhases>();
    auto record = start_fetch_reaching_network_phases(records, 1, observers_intercepting({ NetworkPhase::BeforeRequestSent }), reached);
    auto decisions = make_ref_counted<NetworkDecisions>();
    EXPECT(reach_network_phase(record, NetworkPhase::BeforeRequestSent, decisions));
    auto continuation_id = reached->interceptions[0].value();

    records.stop(FetchId { 1 });
    records.stop(FetchId { 1 });
    records.resolve_network_interception(interception_answer(1, continuation_id, ContinueFetch {}));

    VERIFY(decisions->decisions.size() == 1);
    EXPECT(decisions->decisions[0].has<FailFetch>());
    EXPECT(misbehaviors.is_empty());
}

TEST_CASE(a_fetch_cannot_wait_at_a_network_phase_once_it_is_stopped)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto reached = make_ref_counted<ReachedNetworkPhases>();
    auto record = start_fetch_reaching_network_phases(records, 1, observers_intercepting({ NetworkPhase::BeforeRequestSent }), reached);
    EXPECT(record->can_wait_at_network_phase(NetworkPhase::BeforeRequestSent));

    records.stop(FetchId { 1 });
    EXPECT(!record->can_wait_at_network_phase(NetworkPhase::BeforeRequestSent));
}

TEST_CASE(an_answer_for_a_network_interception_whose_record_is_gone_is_dropped)
{
    Vector<ByteString> misbehaviors;
    FetchEngineRecords records { make<MisbehaviorRecordingAgent>(misbehaviors) };
    auto reached = make_ref_counted<ReachedNetworkPhases>();
    auto decisions = make_ref_counted<NetworkDecisions>();
    ContinuationId continuation_id { 0 };
    {
        auto record = start_fetch_reaching_network_phases(records, 1, observers_intercepting({ NetworkPhase::AuthRequired }), reached);
        EXPECT(reach_network_phase(record, NetworkPhase::AuthRequired, decisions));
        continuation_id = reached->interceptions[0].value();
    }

    records.resolve_network_interception(interception_answer(1, continuation_id, CancelAuthentication {}));
    EXPECT(decisions->decisions.is_empty());
    EXPECT(misbehaviors.is_empty());
}

TEST_CASE(an_answer_naming_another_continuation_of_the_fetch_is_dropped)
{
    Vector<ByteString> misbehaviors;
    FetchEngineRecords records { make<MisbehaviorRecordingAgent>(misbehaviors) };
    auto reached = make_ref_counted<ReachedNetworkPhases>();
    auto record = start_fetch_reaching_network_phases(records, 1, observers_intercepting({ NetworkPhase::ResponseStarted }), reached);
    auto redirect_continuation_id = open_continuation(record);
    record->main_fetch_hands_over(delivery());
    EXPECT(settled(resolve_redirect(records, answer(1, redirect_continuation_id, RedirectAnswer::Follow))));
    auto decisions = make_ref_counted<NetworkDecisions>();
    EXPECT(reach_network_phase(record, NetworkPhase::ResponseStarted, decisions));

    records.resolve_network_interception(interception_answer(1, redirect_continuation_id, ContinueFetch {}));
    EXPECT(decisions->decisions.is_empty());
    EXPECT(misbehaviors.is_empty());
}

TEST_CASE(an_answer_the_engine_never_offered_or_for_a_fetch_not_started_is_misbehavior)
{
    Vector<ByteString> misbehaviors;
    FetchEngineRecords records { make<MisbehaviorRecordingAgent>(misbehaviors) };
    auto reached = make_ref_counted<ReachedNetworkPhases>();
    auto record = start_fetch_reaching_network_phases(records, 1, observers_intercepting({ NetworkPhase::BeforeRequestSent }), reached);
    auto decisions = make_ref_counted<NetworkDecisions>();
    EXPECT(reach_network_phase(record, NetworkPhase::BeforeRequestSent, decisions));
    auto continuation_id = reached->interceptions[0].value();

    records.resolve_network_interception(interception_answer(1, ContinuationId { continuation_id.value() + 1 }, ContinueFetch {}));
    records.resolve_network_interception(interception_answer(2, continuation_id, ContinueFetch {}));

    EXPECT(decisions->decisions.is_empty());
    EXPECT_EQ(misbehaviors, (Vector<ByteString> {
                                "The agent answered a network interception the engine never offered",
                                "The agent answered a network interception of a fetch it has not started",
                            }));
}

TEST_CASE(a_network_decision_its_phase_does_not_take_is_misbehavior)
{
    struct Case {
        NetworkPhase phase;
        NetworkDecision decision;
        bool is_taken;
    };
    Vector<Case> cases;
    for (auto phase : { NetworkPhase::BeforeRequestSent, NetworkPhase::ResponseStarted, NetworkPhase::AuthRequired }) {
        cases.append({ phase, ContinueFetch {}, true });
        cases.append({ phase, FailFetch {}, true });
        cases.append({ phase, ProvideResponse {}, true });
        cases.append({ phase, ModifyRequest {}, phase == NetworkPhase::BeforeRequestSent });
        cases.append({ phase, ModifyResponse {}, phase != NetworkPhase::BeforeRequestSent });
        cases.append({ phase, Authenticate {}, phase == NetworkPhase::AuthRequired });
        cases.append({ phase, CancelAuthentication {}, phase == NetworkPhase::AuthRequired });
    }

    for (auto& test_case : cases) {
        Vector<ByteString> misbehaviors;
        FetchEngineRecords records { make<MisbehaviorRecordingAgent>(misbehaviors) };
        auto reached = make_ref_counted<ReachedNetworkPhases>();
        auto record = start_fetch_reaching_network_phases(records, 1, observers_intercepting({ test_case.phase }), reached);
        auto decisions = make_ref_counted<NetworkDecisions>();
        EXPECT(reach_network_phase(record, test_case.phase, decisions));

        records.resolve_network_interception(interception_answer(1, reached->interceptions[0].value(), move(test_case.decision)));
        if (test_case.is_taken) {
            EXPECT_EQ(decisions->decisions.size(), 1u);
            EXPECT(misbehaviors.is_empty());
        } else {
            EXPECT(decisions->decisions.is_empty());
            EXPECT_EQ(misbehaviors, (Vector<ByteString> { "The agent answered a network interception with a decision its phase does not take" }));
        }
    }
}

namespace {

struct HandleFetchOffers : RefCounted<HandleFetchOffers> {
    Vector<ContinuationId> continuations;
};

// Records the continuation of each handle fetch the engine offers, and ignores every other event.
class HandleFetchRecordingEventSink final : public EngineEventSink {
public:
    explicit HandleFetchRecordingEventSink(NonnullRefPtr<HandleFetchOffers> offers)
        : m_offers(move(offers))
    {
    }

    virtual void handle_event(EngineEvent event) override
    {
        if (auto const* offer = event.get_pointer<Event::HandleFetch>())
            m_offers->continuations.append(offer->continuation_id);
    }

private:
    NonnullRefPtr<HandleFetchOffers> m_offers;
};

struct HandleFetchResumptions : RefCounted<HandleFetchResumptions> {
    Vector<RefPtr<Web::Fetch::Infrastructure::Response>> responses;
};

}

static NonnullRefPtr<FetchEngineRecord> start_fetch_offering_handle_fetch(FetchEngineRecords& records, u64 fetch_id, NonnullRefPtr<HandleFetchOffers> offers)
{
    return records.start(FetchId { fetch_id }, make<HandleFetchRecordingEventSink>(move(offers)), NetworkActivityObservers::create()).release_nonnull();
}

static NonnullRefPtr<Web::Fetch::Infrastructure::FetchParams> handle_fetch_params()
{
    auto site_compatibility = make_ref_counted<Web::SharedSiteCompatibilityData>(Web::SiteCompatibilityData {});
    auto loader_config = make_ref_counted<Web::LoaderConfigSnapshot>(Web::LoaderConfig { .user_agent = {}, .site_compatibility = move(site_compatibility), .preferred_languages = {} });
    return Web::Fetch::Infrastructure::FetchParams::create({}, Web::Fetch::Infrastructure::FetchControlBlock::create(), Web::Fetch::Infrastructure::Request::create(), Web::Fetch::Infrastructure::FetchTimingInfo::create(), move(loader_config));
}

// Has the record's fetch wait for handle fetch, and records each response it resumes with.
static void wait_for_handle_fetch(FetchEngineRecord& record, NonnullRefPtr<HandleFetchResumptions> resumptions)
{
    record.wait_for_handle_fetch(handle_fetch_params(), Web::Fetch::Infrastructure::Request::create(), [resumptions](RefPtr<Web::Fetch::Infrastructure::Response> response) {
        resumptions->responses.append(move(response));
    });
}

static Command::ResolveHandleFetch handle_fetch_answer(u64 fetch_id, ContinuationId continuation_id, RefPtr<Web::Fetch::Infrastructure::Response> response)
{
    return { .fetch_id = FetchId { fetch_id }, .continuation_id = continuation_id, .response = move(response) };
}

TEST_CASE(a_handle_fetch_wait_resumes_once_with_what_the_agent_answers)
{
    Vector<ByteString> misbehaviors;
    FetchEngineRecords records { make<MisbehaviorRecordingAgent>(misbehaviors) };
    auto offers = make_ref_counted<HandleFetchOffers>();
    auto answered = start_fetch_offering_handle_fetch(records, 1, offers);
    auto fallen_back = start_fetch_offering_handle_fetch(records, 2, offers);
    auto resumptions = make_ref_counted<HandleFetchResumptions>();
    wait_for_handle_fetch(answered, resumptions);
    wait_for_handle_fetch(fallen_back, resumptions);
    VERIFY(offers->continuations.size() == 2);
    EXPECT(resumptions->responses.is_empty());

    auto response = Web::Fetch::Infrastructure::Response::create();
    records.resolve_handle_fetch(handle_fetch_answer(1, offers->continuations[0], response));
    records.resolve_handle_fetch(handle_fetch_answer(2, offers->continuations[1], nullptr));
    VERIFY(resumptions->responses.size() == 2);
    EXPECT_EQ(resumptions->responses[0].ptr(), response.ptr());
    EXPECT(!resumptions->responses[1]);

    // The waits are resolved, so a second answer is dropped.
    records.resolve_handle_fetch(handle_fetch_answer(1, offers->continuations[0], nullptr));
    EXPECT_EQ(resumptions->responses.size(), 2u);
    EXPECT(misbehaviors.is_empty());
}

TEST_CASE(a_stop_resumes_a_handle_fetch_wait_once_with_a_network_error_and_drops_a_later_answer)
{
    Vector<ByteString> misbehaviors;
    FetchEngineRecords records { make<MisbehaviorRecordingAgent>(misbehaviors) };
    auto offers = make_ref_counted<HandleFetchOffers>();
    auto record = start_fetch_offering_handle_fetch(records, 1, offers);
    auto resumptions = make_ref_counted<HandleFetchResumptions>();
    wait_for_handle_fetch(record, resumptions);

    records.stop(FetchId { 1 });
    records.stop(FetchId { 1 });
    records.resolve_handle_fetch(handle_fetch_answer(1, offers->continuations[0], Web::Fetch::Infrastructure::Response::create()));

    VERIFY(resumptions->responses.size() == 1);
    EXPECT(resumptions->responses[0] && resumptions->responses[0]->is_network_error());
    EXPECT(misbehaviors.is_empty());
}

TEST_CASE(offering_a_stopped_fetch_to_handle_fetch_is_an_engine_bug)
{
    FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
    auto offers = make_ref_counted<HandleFetchOffers>();
    auto record = start_fetch_offering_handle_fetch(records, 1, offers);
    EXPECT(!record->is_stopped());

    records.stop(FetchId { 1 });
    EXPECT(record->is_stopped());
    EXPECT_DEATH("Waiting for handle fetch once the fetch is stopped", wait_for_handle_fetch(record, make_ref_counted<HandleFetchResumptions>()));
}

TEST_CASE(an_answer_for_a_handle_fetch_wait_whose_record_is_gone_is_dropped)
{
    Vector<ByteString> misbehaviors;
    FetchEngineRecords records { make<MisbehaviorRecordingAgent>(misbehaviors) };
    auto offers = make_ref_counted<HandleFetchOffers>();
    auto resumptions = make_ref_counted<HandleFetchResumptions>();
    {
        auto record = start_fetch_offering_handle_fetch(records, 1, offers);
        wait_for_handle_fetch(record, resumptions);
    }

    records.resolve_handle_fetch(handle_fetch_answer(1, offers->continuations[0], Web::Fetch::Infrastructure::Response::create()));
    EXPECT(resumptions->responses.is_empty());
    EXPECT(misbehaviors.is_empty());
}

TEST_CASE(a_handle_fetch_answer_naming_another_continuation_of_the_fetch_is_dropped)
{
    Vector<ByteString> misbehaviors;
    FetchEngineRecords records { make<MisbehaviorRecordingAgent>(misbehaviors) };
    auto offers = make_ref_counted<HandleFetchOffers>();
    auto record = start_fetch_offering_handle_fetch(records, 1, offers);
    auto redirect_continuation_id = open_continuation(record);
    record->main_fetch_hands_over(delivery());
    EXPECT(settled(resolve_redirect(records, answer(1, redirect_continuation_id, RedirectAnswer::Follow))));
    auto resumptions = make_ref_counted<HandleFetchResumptions>();
    wait_for_handle_fetch(record, resumptions);

    records.resolve_handle_fetch(handle_fetch_answer(1, redirect_continuation_id, Web::Fetch::Infrastructure::Response::create()));
    EXPECT(resumptions->responses.is_empty());
    EXPECT(misbehaviors.is_empty());
}

TEST_CASE(a_handle_fetch_answer_the_engine_never_offered_or_for_a_fetch_not_started_is_misbehavior)
{
    Vector<ByteString> misbehaviors;
    FetchEngineRecords records { make<MisbehaviorRecordingAgent>(misbehaviors) };
    auto offers = make_ref_counted<HandleFetchOffers>();
    auto record = start_fetch_offering_handle_fetch(records, 1, offers);
    auto resumptions = make_ref_counted<HandleFetchResumptions>();
    wait_for_handle_fetch(record, resumptions);
    auto continuation_id = offers->continuations[0];

    records.resolve_handle_fetch(handle_fetch_answer(1, ContinuationId { continuation_id.value() + 1 }, nullptr));
    records.resolve_handle_fetch(handle_fetch_answer(2, continuation_id, nullptr));

    EXPECT(resumptions->responses.is_empty());
    EXPECT_EQ(misbehaviors, (Vector<ByteString> {
                                "The agent resolved a wait for handle fetch that the engine never offered",
                                "The agent resolved a wait for handle fetch of a fetch it has not started",
                            }));
}

TEST_CASE(the_records_destruction_drops_the_continuations_that_hold_their_records)
{
    bool interception_destroyed = false;
    bool preload_wait_destroyed = false;
    bool handle_fetch_wait_destroyed = false;
    {
        FetchEngineRecords records { make<FetchEngineRecords::Agent>() };
        auto reached = make_ref_counted<ReachedNetworkPhases>();
        auto intercepted = start_fetch_reaching_network_phases(records, 1, observers_intercepting({ NetworkPhase::ResponseStarted }), reached);
        auto flag = make_ref_counted<DestructionFlag>(interception_destroyed);
        VERIFY(intercepted->can_wait_at_network_phase(NetworkPhase::ResponseStarted));
        intercepted->wait_at_network_phase(network_phase_activity(NetworkPhase::ResponseStarted), [intercepted, flag](NetworkDecision) { });

        auto waiting = start_fetch(records, 2);
        auto preload_flag = make_ref_counted<DestructionFlag>(preload_wait_destroyed);
        waiting->wait_for_preload([waiting, preload_flag](RefPtr<Web::Fetch::Infrastructure::Response>) { });

        auto handled = start_fetch(records, 3);
        auto handle_fetch_flag = make_ref_counted<DestructionFlag>(handle_fetch_wait_destroyed);
        handled->wait_for_handle_fetch(handle_fetch_params(), Web::Fetch::Infrastructure::Request::create(), [handled, handle_fetch_flag](RefPtr<Web::Fetch::Infrastructure::Response>) { });
    }
    EXPECT(interception_destroyed);
    EXPECT(preload_wait_destroyed);
    EXPECT(handle_fetch_wait_destroyed);
}
