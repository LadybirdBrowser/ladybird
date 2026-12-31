/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "FetchTestDocument.h"
#include <AK/RefCounted.h>
#include <AK/Time.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibFetch/Fetch/Engine/EngineEvent.h>
#include <LibFetch/Fetch/Engine/FetchBodyDeliveryGate.h>
#include <LibFetch/Fetch/Engine/FetchByteChannel.h>
#include <LibFetch/Fetch/Engine/FetchEngineRecord.h>
#include <LibFetch/Fetch/Engine/WholeBodyTransport.h>
#include <LibFetch/Fetch/Fetching/NetworkBodyPump.h>
#include <LibFetch/Fetch/Infrastructure/FetchParams.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibFetch/Loader/LoaderConfig.h>
#include <LibTest/TestCase.h>
#include <LibWeb/Fetch/Fetching/BodyStreamPullSource.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Streams/ReadableStream.h>
#include <LibWeb/Streams/ReadableStreamDefaultReader.h>

using Web::Fetch::Engine::DeliveryId;
using Web::Fetch::Engine::FetchBodyDeliveryGate;
using Web::Fetch::Engine::FetchByteChannel;
using Web::Fetch::Engine::FetchByteChannelConsumerSink;
using Web::Fetch::Engine::FetchByteChannelProducerSink;
using Web::Fetch::Engine::Event::EndOfBody;
using Web::Fetch::Fetching::NetworkBodyPump;
using Web::Fetch::Infrastructure::Body;
using Web::Fetch::Infrastructure::FetchAlgorithms;
using Web::Fetch::Infrastructure::FetchParams;
using Web::Fetch::Infrastructure::MAX_SNIFF_BYTES;
using Web::Fetch::Infrastructure::Response;

namespace {

class IgnoringProducerSink final : public FetchByteChannelProducerSink {
public:
    virtual void grant_credit(u64) override { }
    virtual void consumer_cancelled() override { }
};

// What one read of a stream gives.
class RecordingReadRequest final : public Web::Streams::ReadRequest {
    GC_CELL(RecordingReadRequest, Web::Streams::ReadRequest);
    GC_DECLARE_ALLOCATOR(RecordingReadRequest);

public:
    virtual void on_chunk(Optional<ByteBuffer> bytes) override
    {
        m_chunk = bytes.release_value();
        m_chunk_received = true;
    }
    virtual void on_close() override { m_closed = true; }
    virtual void on_error(Web::Streams::StreamError) override { m_errored = true; }

    bool settled() const { return m_chunk_received || m_closed || m_errored; }
    StringView chunk() const { return m_chunk_received ? StringView { m_chunk } : "<no chunk>"sv; }
    bool closed() const { return m_closed; }

private:
    ByteBuffer m_chunk;
    bool m_chunk_received { false };
    bool m_closed { false };
    bool m_errored { false };
};

GC_DEFINE_ALLOCATOR(RecordingReadRequest);

NonnullRefPtr<FetchParams> create_sync_xhr_fetch_params(Web::Fetch::Infrastructure::FetchController& controller)
{
    auto algorithms = FetchAlgorithms::create(FetchAlgorithms::Input { Web::Fetch::Engine::BodyIntent::SyncAccumulate });
    auto request = Web::Fetch::Infrastructure::Request::create();
    auto timing_info = Web::Fetch::Infrastructure::FetchTimingInfo::create();
    return controller.create_fetch_params(move(request), algorithms, move(timing_info), Web::current_loader_config());
}

struct BodyStreamHarness {
    BodyStreamHarness()
        : settings(create_test_document()->relevant_settings_object())
    {
    }

    void create_stream(FetchByteChannel::Watermarks watermarks = { .low = 16, .high = 64 })
    {
        Web::HTML::TemporaryExecutionContext execution_context { *settings, Web::HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
        channel = FetchByteChannel::create(watermarks, adopt_ref(*new IgnoringProducerSink));
        body = Web::Fetch::Fetching::create_body_from_channel(Web::Streams::ReadableStream::create(*settings), fetch_controller, *channel);
        stream = body->stream();
    }

    // The bytes the channel holds that have not been pulled into the stream.
    u64 channel_byte_count()
    {
        return channel->peek_up_to(0).buffered_byte_count;
    }

    // Reads one chunk of the stream, running the event loop until the read settles, or for ten seconds.
    GC::Ref<RecordingReadRequest> read()
    {
        auto request = GC::Heap::the().allocate<RecordingReadRequest>();
        {
            Web::HTML::TemporaryExecutionContext execution_context { *settings, Web::HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
            if (!reader)
                reader = MUST(stream->get_a_reader());
            reader->read_a_chunk(*request);
        }
        if (!request->settled()) {
            auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(10), [] { });
            deadline->start();
            Web::HTML::main_thread_event_loop().spin_until(GC::create_function(GC::Heap::the(), GC::captures(request, deadline->make_weak_ptr<Core::Timer>()), [](auto& request, auto& deadline) {
                return request->settled() || !deadline || !deadline->is_active();
            }));
        }
        return request;
    }

    // The event loop runs no task while the handle lives.
    Web::HTML::EventLoop::PauseHandle pause_event_loop() const
    {
        Web::HTML::TemporaryExecutionContext execution_context { *settings, Web::HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
        return Web::HTML::main_thread_event_loop().pause(Web::HTML::EventLoop::UpdateTheRendering::No);
    }

    // Runs every deferred invocation queued so far, which includes every channel wake.
    static void run_wakes()
    {
        for (size_t i = 0; i < 3; ++i)
            Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
    }

    GC::Ref<Web::HTML::EnvironmentSettingsObject> settings;
    RefPtr<FetchParams const> fetch_params;
    GC::Ptr<Web::Fetch::Infrastructure::FetchController> fetch_controller;
    RefPtr<FetchByteChannel> channel;
    GC::Ptr<Body> body;
    GC::Ptr<Web::Streams::ReadableStream> stream;
    GC::Ptr<Web::Streams::ReadableStreamDefaultReader> reader;
};

struct SniffWaiter : RefCounted<SniffWaiter> {
    GC_HOLDS_NO_CELL_EDGES;

    size_t wake_count { 0 };
    ByteBuffer bytes;
    Optional<Body::SniffOutcome> outcome;

    Body::SniffBytesCallback callback(GC::Heap& heap)
    {
        return GC::create_function(heap, GC::captures(NonnullRefPtr { *this }), [](auto& waiter, Body::SniffBytes sniff_bytes) {
            ++waiter->wake_count;
            waiter->bytes = MUST(ByteBuffer::copy(sniff_bytes.bytes));
            waiter->outcome = sniff_bytes.outcome;
        });
    }
};

// A value that the callbacks of a test change, and the test reads afterwards.
template<typename T>
struct SharedValue : RefCounted<SharedValue<T>> {
    GC_HOLDS_NO_CELL_EDGES;

    T value {};
};

Core::ImmutableBytes make_bytes(size_t size, u8 first_value)
{
    auto bytes = MUST(ByteBuffer::create_uninitialized(size));
    for (size_t i = 0; i < size; ++i)
        bytes[i] = static_cast<u8>(first_value + i);
    return Core::ImmutableBytes::adopt(move(bytes));
}

// Runs channel wakes and networking tasks until the waiter has woken, or for ten seconds.
void wait_for_wake(GC::Heap& heap, NonnullRefPtr<SniffWaiter> const& waiter)
{
    auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(10), [] { });
    deadline->start();
    Web::HTML::main_thread_event_loop().spin_until(GC::create_function(heap, GC::captures(waiter, deadline->make_weak_ptr<Core::Timer>()), [](auto& waiter, auto& deadline) {
        return waiter->wake_count > 0 || !deadline || !deadline->is_active();
    }));
}

// Runs channel wakes and every networking task they queue.
void run_wakes_and_tasks(GC::Heap& heap)
{
    BodyStreamHarness::run_wakes();
    auto reached = make_ref_counted<SharedValue<bool>>();
    Web::HTML::queue_a_task(Web::HTML::Task::Source::Networking, Web::HTML::main_thread_event_loop(), nullptr, GC::create_function(heap, GC::captures(reached), [](auto& reached) {
        reached->value = true;
    }));
    Web::HTML::main_thread_event_loop().spin_until(GC::create_function(heap, GC::captures(reached), [](auto& reached) { return reached->value; }));
}

}

TEST_CASE(an_error_reaches_a_stream_nobody_reads)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    BodyStreamHarness harness;
    harness.create_stream();

    (void)harness.channel->error({ .message = MUST(ByteBuffer::copy("failed"sv.bytes())) });
    EXPECT(harness.stream->is_readable());

    BodyStreamHarness::run_wakes();
    EXPECT(harness.stream->is_errored());
}

TEST_CASE(an_empty_close_closes_a_stream_nobody_reads)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    BodyStreamHarness harness;
    harness.create_stream();

    (void)harness.channel->close();
    EXPECT(harness.stream->is_readable());

    BodyStreamHarness::run_wakes();
    EXPECT(harness.stream->is_closed());
}

TEST_CASE(a_close_leaves_unread_bytes_readable)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    BodyStreamHarness harness;
    harness.create_stream();

    EXPECT_EQ(harness.channel->write(MUST(Core::ImmutableBytes::copy("unread"sv.bytes()))), FetchByteChannel::WriteResult::Accepted);
    (void)harness.channel->close();

    BodyStreamHarness::run_wakes();
    EXPECT(harness.stream->is_readable());
    EXPECT_EQ(harness.channel_byte_count(), 6u);

    auto read = harness.read();
    EXPECT_EQ(read->chunk(), "unread"sv);
    EXPECT(harness.stream->is_closed());
}

TEST_CASE(bytes_reach_a_stream_while_the_event_loop_is_paused)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    BodyStreamHarness harness;
    auto& controller_registry = Web::HTML::surrounding_agent().fetch_controller_registry;
    harness.fetch_controller = Web::Fetch::Infrastructure::FetchController::create(controller_registry);
    harness.fetch_params = create_sync_xhr_fetch_params(*harness.fetch_controller);
    auto pause = harness.pause_event_loop();
    harness.create_stream();

    EXPECT_EQ(harness.channel->write(MUST(Core::ImmutableBytes::copy("pushed"sv.bytes()))), FetchByteChannel::WriteResult::Accepted);
    BodyStreamHarness::run_wakes();
    EXPECT_EQ(harness.channel_byte_count(), 0u);

    (void)harness.channel->close();
    BodyStreamHarness::run_wakes();
    EXPECT(harness.stream->is_readable());

    auto read = harness.read();
    EXPECT_EQ(read->chunk(), "pushed"sv);
    EXPECT(harness.stream->is_closed());
}

TEST_CASE(sniffing_waits_for_the_resource_header_and_leaves_it_in_the_channel)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    BodyStreamHarness harness;
    harness.create_stream({ .low = 2 * KiB, .high = 4 * KiB });
    auto& heap = GC::Heap::the();

    auto waiter = make_ref_counted<SniffWaiter>();
    harness.body->wait_for_sniff_bytes(waiter->callback(heap));

    auto whole_body = make_bytes(2000, 0);
    EXPECT_EQ(harness.channel->write(whole_body.slice(0, 500)), FetchByteChannel::WriteResult::Accepted);
    run_wakes_and_tasks(heap);
    EXPECT_EQ(waiter->wake_count, 0u);

    EXPECT_EQ(harness.channel->write(whole_body.slice(500, 1500)), FetchByteChannel::WriteResult::Accepted);
    EXPECT_EQ(waiter->wake_count, 0u);
    wait_for_wake(heap, waiter);
    EXPECT_EQ(waiter->wake_count, 1u);
    EXPECT(waiter->outcome == Body::SniffOutcome::Complete);
    EXPECT_EQ(waiter->bytes.bytes(), whole_body.bytes().trim(MAX_SNIFF_BYTES));

    // A transfer of the body after sniffing still carries it from its first byte.
    ByteBuffer transferred;
    for (auto const& taken : harness.channel->transfer_out())
        transferred.append(taken.bytes());
    EXPECT_EQ(transferred.bytes(), whole_body.bytes());
}

TEST_CASE(sniffing_a_body_set_up_during_a_pause_waits_for_the_resource_header)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    BodyStreamHarness harness;
    auto& heap = GC::Heap::the();
    auto whole_body = make_bytes(2000, 0);
    {
        auto pause = harness.pause_event_loop();
        harness.create_stream({ .low = 2 * KiB, .high = 4 * KiB });
        EXPECT_EQ(harness.channel->write(whole_body.slice(0, 100)), FetchByteChannel::WriteResult::Accepted);
        BodyStreamHarness::run_wakes();
    }

    EXPECT_EQ(harness.channel->write(whole_body.slice(100, 400)), FetchByteChannel::WriteResult::Accepted);
    auto waiter = make_ref_counted<SniffWaiter>();
    harness.body->wait_for_sniff_bytes(waiter->callback(heap));
    run_wakes_and_tasks(heap);
    EXPECT_EQ(waiter->wake_count, 0u);

    EXPECT_EQ(harness.channel->write(whole_body.slice(500, 1500)), FetchByteChannel::WriteResult::Accepted);
    wait_for_wake(heap, waiter);
    EXPECT_EQ(waiter->wake_count, 1u);
    EXPECT(waiter->outcome == Body::SniffOutcome::Complete);
    EXPECT_EQ(waiter->bytes.bytes(), whole_body.bytes().trim(MAX_SNIFF_BYTES));

    ByteBuffer transferred;
    for (auto const& taken : harness.channel->transfer_out())
        transferred.append(taken.bytes());
    EXPECT_EQ(transferred.bytes(), whole_body.bytes());
}

TEST_CASE(sniffing_a_body_that_ends_short_gives_all_of_it)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    BodyStreamHarness harness;
    harness.create_stream({ .low = 2 * KiB, .high = 4 * KiB });
    auto& heap = GC::Heap::the();

    auto waiter = make_ref_counted<SniffWaiter>();
    harness.body->wait_for_sniff_bytes(waiter->callback(heap));

    EXPECT_EQ(harness.channel->write(MUST(Core::ImmutableBytes::copy("short"sv.bytes()))), FetchByteChannel::WriteResult::Accepted);
    (void)harness.channel->close();
    EXPECT_EQ(waiter->wake_count, 0u);
    wait_for_wake(heap, waiter);
    EXPECT_EQ(waiter->wake_count, 1u);
    EXPECT(waiter->outcome == Body::SniffOutcome::Complete);
    EXPECT_EQ(waiter->bytes, MUST(ByteBuffer::copy("short"sv.bytes())));
}

TEST_CASE(sniffing_a_body_that_errors_fails)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    BodyStreamHarness harness;
    harness.create_stream({ .low = 2 * KiB, .high = 4 * KiB });
    auto& heap = GC::Heap::the();

    auto waiter = make_ref_counted<SniffWaiter>();
    harness.body->wait_for_sniff_bytes(waiter->callback(heap));

    EXPECT_EQ(harness.channel->write(MUST(Core::ImmutableBytes::copy("partial"sv.bytes()))), FetchByteChannel::WriteResult::Accepted);
    (void)harness.channel->error({ .message = MUST(ByteBuffer::copy("failed"sv.bytes())) });
    EXPECT_EQ(waiter->wake_count, 0u);
    wait_for_wake(heap, waiter);
    EXPECT_EQ(waiter->wake_count, 1u);
    EXPECT(waiter->outcome == Body::SniffOutcome::Failed);
    EXPECT_EQ(waiter->bytes.bytes(), "partial"sv.bytes());
}

TEST_CASE(sniffing_keeps_a_complete_header_through_a_later_error)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    BodyStreamHarness harness;
    harness.create_stream({ .low = 2 * KiB, .high = 4 * KiB });
    auto& heap = GC::Heap::the();

    auto waiter = make_ref_counted<SniffWaiter>();
    harness.body->wait_for_sniff_bytes(waiter->callback(heap));

    // The body fails once its resource header is complete, before the sniff waiter's wake has run.
    auto header = make_bytes(MAX_SNIFF_BYTES, 0);
    EXPECT_EQ(harness.channel->write(header), FetchByteChannel::WriteResult::Accepted);
    (void)harness.channel->error({ .message = MUST(ByteBuffer::copy("failed"sv.bytes())) });
    EXPECT_EQ(waiter->wake_count, 0u);
    wait_for_wake(heap, waiter);
    EXPECT_EQ(waiter->wake_count, 1u);
    EXPECT(waiter->outcome == Body::SniffOutcome::Complete);
    EXPECT_EQ(waiter->bytes.bytes(), header.bytes());

    BodyStreamHarness::run_wakes();
    EXPECT(harness.stream->is_errored());
}

// A transport's teardown cancels or transfers the channel itself, before the resource header is complete or after the
// channel kept it, and the sniff fails once either way.
static void check_a_channel_ending_fails_the_sniff_once(size_t written_byte_count, bool transfer)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    BodyStreamHarness harness;
    harness.create_stream({ .low = 2 * KiB, .high = 4 * KiB });
    auto& heap = GC::Heap::the();

    auto waiter = make_ref_counted<SniffWaiter>();
    harness.body->wait_for_sniff_bytes(waiter->callback(heap));
    EXPECT_EQ(harness.channel->write(make_bytes(written_byte_count, 0)), FetchByteChannel::WriteResult::Accepted);
    if (transfer)
        (void)harness.channel->transfer_out();
    else
        (void)harness.channel->cancel();

    wait_for_wake(heap, waiter);
    run_wakes_and_tasks(heap);
    EXPECT_EQ(waiter->wake_count, 1u);
    EXPECT(waiter->outcome == Body::SniffOutcome::Failed);
}

TEST_CASE(a_cancelled_channel_fails_a_sniff_short_of_its_header)
{
    check_a_channel_ending_fails_the_sniff_once(100, false);
}

TEST_CASE(a_cancelled_channel_fails_a_sniff_whose_header_it_kept)
{
    check_a_channel_ending_fails_the_sniff_once(MAX_SNIFF_BYTES, false);
}

TEST_CASE(a_transferred_channel_fails_a_sniff_short_of_its_header)
{
    check_a_channel_ending_fails_the_sniff_once(100, true);
}

TEST_CASE(a_transferred_channel_fails_a_sniff_whose_header_it_kept)
{
    check_a_channel_ending_fails_the_sniff_once(MAX_SNIFF_BYTES, true);
}

TEST_CASE(a_body_over_bytes_sniffs_at_once)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    BodyStreamHarness harness;
    auto& heap = GC::Heap::the();

    auto bytes = make_bytes(2000, 0);
    auto body = Body::create_over_bytes(Web::Streams::ReadableStream::create(*harness.settings), bytes);
    auto sniff_bytes = body->sniff_bytes_if_available();
    EXPECT(sniff_bytes.has_value());
    EXPECT_EQ(sniff_bytes->bytes, bytes.bytes().trim(MAX_SNIFF_BYTES));

    auto waiter = make_ref_counted<SniffWaiter>();
    body->wait_for_sniff_bytes(waiter->callback(heap));
    EXPECT_EQ(waiter->wake_count, 1u);
}

namespace {

class CountingConsumerSink final : public FetchByteChannelConsumerSink {
public:
    virtual void wake(Web::Fetch::Engine::WakeTicket) override { ++wake_count; }

    size_t wake_count { 0 };
};

class IgnoringEventSink final : public Web::Fetch::Engine::EngineEventSink {
public:
    virtual void handle_event(Web::Fetch::Engine::EngineEvent) override { }
};

}

TEST_CASE(stopping_a_whole_body_transport_cancels_its_channel_ends_its_load_and_wakes_its_reader)
{
    Core::EventLoop event_loop;
    auto gate = FetchBodyDeliveryGate::create(FetchBodyDeliveryGate::NavigationHold::None);
    auto channel = FetchByteChannel::create({ .low = 16, .high = 64 }, gate->create_channel_sink());
    gate->grant_credit(channel->initial_credit());
    auto reader = adopt_ref(*new CountingConsumerSink);
    channel->attach_consumer(reader);
    (void)channel->arm_waiter(FetchByteChannel::EndOnly {});

    Web::Fetch::Engine::FetchEngineRecords records { make<Web::Fetch::Engine::FetchEngineRecords::Agent>() };
    auto record = records.start(Web::Fetch::Engine::FetchId { 1 }, make<IgnoringEventSink>(), Web::Fetch::Engine::NetworkActivityObservers::create());
    auto load = record->start_load();
    auto transport = Web::Fetch::Fetching::create_whole_body_transport(*gate, *channel, load);
    transport->attach_to(gate);
    transport->set_body(make_bytes(1000, 0), [&](Requests::ResponseData data) {
        EXPECT_EQ(gate->did_deliver(data.bytes().size()), Web::Fetch::Engine::FetchBodyDeliveryGate::DeliveryResult::Accepted);
        (void)channel->write(MUST(Core::ImmutableBytes::copy(data.bytes())));
    });
    event_loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(channel->peek_up_to(0).buffered_byte_count, 64u);
    EXPECT_EQ(reader->wake_count, 0u);

    transport->stop();
    EXPECT(channel->peek_up_to(0).state.has<FetchByteChannel::ConsumerCancelled>());
    EXPECT(load->has_ended());
    EXPECT_EQ(reader->wake_count, 1u);
}

static EndOfBody end_of_body(DeliveryId delivery_id, double end_time)
{
    return { .delivery_id = delivery_id, .end_time = end_time };
}

TEST_CASE(the_end_of_a_body_runs_only_the_steps_awaited_for_its_delivery)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    BodyStreamHarness harness;
    auto& heap = GC::Heap::the();
    auto& controller_registry = Web::HTML::surrounding_agent().fetch_controller_registry;
    auto controller = Web::Fetch::Infrastructure::FetchController::create(controller_registry);

    // A later delivery's steps replace an earlier delivery's, and run once, given the body's end time.
    auto earlier_runs = make_ref_counted<SharedValue<size_t>>();
    auto later_end_times = make_ref_counted<SharedValue<Vector<double>>>();
    controller->when_body_ends(DeliveryId(1), GC::create_function(heap, GC::captures(earlier_runs), [](auto& earlier_runs, double) { ++earlier_runs->value; }));
    controller->when_body_ends(DeliveryId(2), GC::create_function(heap, GC::captures(later_end_times), [](auto& later_end_times, double end_time) { later_end_times->value.append(end_time); }));
    controller->did_end_body(end_of_body(DeliveryId(1), 30));
    EXPECT_EQ(earlier_runs->value, 0u);
    EXPECT(later_end_times->value.is_empty());
    controller->did_end_body(end_of_body(DeliveryId(2), 60));
    controller->did_end_body(end_of_body(DeliveryId(2), 90));
    EXPECT_EQ(later_end_times->value, (Vector<double> { 60 }));

    // A stopped fetch runs no awaited steps.
    controller->when_body_ends(DeliveryId(3), GC::create_function(heap, GC::captures(earlier_runs), [](auto& earlier_runs, double) { ++earlier_runs->value; }));
    controller->stop_fetch();
    controller->did_end_body(end_of_body(DeliveryId(3), 30));
    EXPECT_EQ(earlier_runs->value, 0u);
}

namespace {

// The sizes of a response's body as the end of the body reached the fetch's agent.
struct BodySizesAtItsEnd : RefCounted<BodySizesAtItsEnd> {
    Vector<Response::BodyInfo> sizes;
};

class BodySizesRecordingEventSink final : public Web::Fetch::Engine::EngineEventSink {
public:
    BodySizesRecordingEventSink(NonnullRefPtr<Response const> response, NonnullRefPtr<BodySizesAtItsEnd> recorded)
        : m_response(move(response))
        , m_recorded(move(recorded))
    {
    }

    virtual void handle_event(Web::Fetch::Engine::EngineEvent event) override
    {
        if (event.has<EndOfBody>())
            m_recorded->sizes.append(m_response->body_info());
    }

private:
    NonnullRefPtr<Response const> m_response;
    NonnullRefPtr<BodySizesAtItsEnd> m_recorded;
};

}

TEST_CASE(a_body_records_its_sizes_in_its_response_before_its_end_reaches_the_agent)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    BodyStreamHarness harness;
    auto& controller_registry = Web::HTML::surrounding_agent().fetch_controller_registry;
    auto controller = Web::Fetch::Infrastructure::FetchController::create(controller_registry);
    auto fetch_params = create_sync_xhr_fetch_params(*controller);
    auto response = Response::create();
    auto recorded = make_ref_counted<BodySizesAtItsEnd>();

    Web::Fetch::Engine::FetchEngineRecords records { make<Web::Fetch::Engine::FetchEngineRecords::Agent>() };
    auto record = records.start(Web::Fetch::Engine::FetchId { 1 }, make<BodySizesRecordingEventSink>(response, recorded), Web::Fetch::Engine::NetworkActivityObservers::create());
    fetch_params->set_engine_record(*record);

    auto pump = NetworkBodyPump::create(fetch_params.ptr(), FetchBodyDeliveryGate::NavigationHold::None);
    pump->set_response(response);
    record->deliver_body(*pump->channel());
    VERIFY(pump->channel()->delivery_id().has_value());
    pump->handle_network_data(Requests::ResponseData::from_bytes("body"sv.bytes()));
    pump->handle_network_complete(3);

    EXPECT_EQ(recorded->sizes.size(), 1u);
    if (recorded->sizes.size() != 1)
        return;
    EXPECT_EQ(recorded->sizes[0].encoded_size, 3u);
    EXPECT_EQ(recorded->sizes[0].decoded_size, 4u);
}

TEST_CASE(cancelling_an_incremental_read_from_outside_any_script_closes_the_stream)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    auto& settings = create_test_document()->relevant_settings_object();
    GC::Ptr<Web::Streams::ReadableStream> stream;
    GC::Ptr<Web::Streams::ReadableStreamDefaultReader> reader;
    {
        Web::HTML::TemporaryExecutionContext execution_context { settings, Web::HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
        auto channel = FetchByteChannel::create({ .low = 16, .high = 64 }, adopt_ref(*new IgnoringProducerSink));
        auto body = Web::Fetch::Fetching::create_body_from_channel(Web::Streams::ReadableStream::create(settings), nullptr, *channel);
        stream = body->stream();
        reader = MUST(stream->get_a_reader());
    }

    Web::Fetch::Infrastructure::cancel_incremental_read(*reader);
    EXPECT(stream->is_closed());
}
