/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "FetchTestFixtures.h"
#include <AK/JsonObject.h>
#include <AK/Random.h>
#include <AK/RefCounted.h>
#include <AK/ScopeGuard.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/Timer.h>
#include <LibFetch/Fetch/Engine/EngineCommand.h>
#include <LibFetch/Fetch/Engine/EngineEvent.h>
#include <LibFetch/Fetch/Engine/FetchBodyDeliveryGate.h>
#include <LibFetch/Fetch/Engine/FetchByteChannel.h>
#include <LibFetch/Fetch/Engine/InlineFetchExecutor.h>
#include <LibFetch/Fetch/Engine/NetworkTransportHandle.h>
#include <LibFetch/Fetch/Engine/WholeBodyTransport.h>
#include <LibFetch/Fetch/Fetching/FetchEngine.h>
#include <LibFetch/Fetch/Fetching/NetworkBodyPump.h>
#include <LibFetch/Fetch/Fetching/NetworkObserverHooks.h>
#include <LibFetch/Fetch/Fetching/PendingResponse.h>
#include <LibFetch/Fetch/Infrastructure/FetchParams.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibFetch/HTML/PotentialCORSRequest.h>
#include <LibFetch/Loader/LoaderConfig.h>
#include <LibFetch/WebDriver/BiDiNetwork.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGC/Function.h>
#include <LibGC/HeapAccess.h>
#include <LibGC/Root.h>
#include <LibGC/Testing.h>
#include <LibIPC/File.h>
#include <LibIPC/Transport.h>
#include <LibRequests/RequestClient.h>
#include <LibTest/TestCase.h>
#include <LibThreading/Thread.h>
#include <LibURL/Parser.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/Testing.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Fetch/Fetching/FetchEventSink.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/Fetch/Infrastructure/Task.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/LinkHeaders.h>
#include <LibWeb/HTML/NavigationParams.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Streams/ReadableStream.h>
#include <LibWeb/Streams/ReadableStreamDefaultReader.h>
#include <LibWeb/WebDriver/BiDi/BiDi.h>
#include <LibWeb/WebDriver/BiDi/Network.h>
#include <LibWeb/WebIDL/DOMException.h>

using Web::Fetch::Engine::FetchBodyDeliveryGate;
using Web::Fetch::Engine::FetchByteChannel;
using Web::Fetch::Engine::NetworkTransportHandle;
using Web::Fetch::Engine::WholeBodyTransport;
using Web::Fetch::Engine::Command::TransportControl;
using Web::Fetch::Engine::Event::EndOfBody;
using Web::Fetch::Engine::Event::ReadRequestBodyStream;
using Web::Fetch::Engine::Event::RequestBodyEndOfBody;
using Web::Fetch::Engine::Event::RequestBodyProgress;
using Web::Fetch::Engine::Event::RequestBodySentFromSource;
using Web::Fetch::Engine::Event::RequestTransmissionEnded;
using Web::Fetch::Engine::Event::TransportActivity;
using Web::Fetch::Fetching::FetchEventSink;
using Web::Fetch::Fetching::NetworkBodyPump;
using Web::Fetch::Fetching::PendingResponse;
using Web::Fetch::Infrastructure::FetchAlgorithms;
using Web::Fetch::Infrastructure::FetchController;
using Web::Fetch::Infrastructure::FetchParams;
using Web::Fetch::Infrastructure::Request;
using Web::Fetch::Infrastructure::Response;
using Web::Fetch::Infrastructure::ResponseView;

using namespace FetchTest;

TEST_CASE(each_algorithm_gets_the_same_response_in_order)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;

    auto& heap = GC::Heap::the();
    auto record = make_ref_counted<AlgorithmCalls>();
    FetchAlgorithms::Input input { Web::Fetch::Engine::BodyIntent::ConsumeForCallback };
    input.process_response = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView> response) {
        record->calls.append("process response"sv);
        record->responses.append(GC::make_root(response));
    });
    input.process_response_end_of_body = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView> response) {
        record->calls.append("process response end-of-body"sv);
        record->responses.append(GC::make_root(response));
    });
    input.process_response_consume_body = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView> response, FetchAlgorithms::BodyBytes body) {
        record->calls.append("process response consume body"sv);
        record->responses.append(GC::make_root(response));
        EXPECT(body.has<Empty>());
    });

    auto request = harness.create_request();
    (void)harness.fetch(request, move(input));
    harness.run_tasks_until(GC::create_function(heap, GC::captures(record), [](auto& record) { return record->calls.size() == 3; }));

    auto const& calls = record->calls;
    auto const& responses = record->responses;
    EXPECT_EQ(calls, (Vector<StringView> { "process response"sv, "process response end-of-body"sv, "process response consume body"sv }));
    VERIFY(responses.size() == 3);
    EXPECT(responses[0]->is_network_error());
    EXPECT_EQ(responses[1].ptr(), responses[0].ptr());
    EXPECT_EQ(responses[2].ptr(), responses[0].ptr());
}

TEST_CASE(each_algorithm_gets_the_same_response_with_a_body_in_order)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;

    auto& heap = GC::Heap::the();
    auto record = make_ref_counted<AlgorithmCalls>();
    FetchAlgorithms::Input input { Web::Fetch::Engine::BodyIntent::ConsumeForCallback };
    input.process_response = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView> response) {
        record->calls.append("process response"sv);
        record->responses.append(GC::make_root(response));
    });
    input.process_response_end_of_body = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView> response) {
        record->calls.append("process response end-of-body"sv);
        record->responses.append(GC::make_root(response));
    });
    input.process_response_consume_body = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView> response, FetchAlgorithms::BodyBytes body) {
        record->calls.append("process response consume body"sv);
        record->responses.append(GC::make_root(response));
        if (auto const* bytes = body.get_pointer<Core::ImmutableBytes>())
            record->consumed_bytes = MUST(ByteBuffer::copy(bytes->bytes()));
    });

    auto request = harness.create_request_for("data:text/plain,hello"sv);
    (void)harness.fetch(request, move(input));
    harness.run_tasks_until(GC::create_function(heap, GC::captures(record), [](auto& record) { return record->calls.size() == 3; }));

    auto const& calls = record->calls;
    auto const& responses = record->responses;
    auto const& consumed_bytes = record->consumed_bytes;
    EXPECT_EQ(calls, (Vector<StringView> { "process response"sv, "process response end-of-body"sv, "process response consume body"sv }));
    VERIFY(responses.size() == 3);
    EXPECT(!responses[0]->is_network_error());
    EXPECT_EQ(responses[1].ptr(), responses[0].ptr());
    EXPECT_EQ(responses[2].ptr(), responses[0].ptr());
    VERIFY(consumed_bytes.has_value());
    EXPECT_EQ(*consumed_bytes, MUST(ByteBuffer::copy("hello"sv.bytes())));
}

namespace {

class IgnoringProducerSink final : public Web::Fetch::Engine::FetchByteChannelProducerSink {
public:
    virtual void grant_credit(u64) override { }
    virtual void consumer_cancelled() override { }
};

}

static FetchAlgorithms::Input algorithms_recording_their_calls(GC::Heap& heap, NonnullRefPtr<AlgorithmCalls> const& record)
{
    FetchAlgorithms::Input input { Web::Fetch::Engine::BodyIntent::ConsumeForCallback };
    input.process_response = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView> response) {
        record->calls.append("process response"sv);
        record->responses.append(GC::make_root(response));
    });
    input.process_response_end_of_body = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView>) {
        record->calls.append("process response end-of-body"sv);
    });
    input.process_response_consume_body = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView>, FetchAlgorithms::BodyBytes body) {
        record->calls.append("process response consume body"sv);
        if (auto const* bytes = body.get_pointer<Core::ImmutableBytes>())
            record->consumed_bytes = MUST(ByteBuffer::copy(bytes->bytes()));
    });
    return input;
}

// Delivers the response with the body to a fetch of the harness's document, as the fetch engine hands a response over,
// and returns what the fetch's algorithms saw once each has run.
static NonnullRefPtr<AlgorithmCalls> deliver_to_a_fetch(FetchHarness const& harness, NonnullRefPtr<Response> response, Web::Fetch::Engine::LocalBodyPresentation body)
{
    auto& heap = GC::Heap::the();
    auto& agent = Web::HTML::surrounding_agent();
    auto record = make_ref_counted<AlgorithmCalls>();
    auto controller = GC::make_root(FetchController::create(agent.fetch_controller_registry));
    auto request = harness.create_request_for("https://example.com/delivered"sv);
    auto algorithms = FetchAlgorithms::create(algorithms_recording_their_calls(heap, record));
    auto timing_info = Web::Fetch::Infrastructure::FetchTimingInfo::create();
    auto fetch_params = controller->create_fetch_params(move(request), algorithms, move(timing_info), Web::current_loader_config());
    controller->set_settings_object(*harness.settings);
    controller->set_task_destination(GC::Ref { *harness.settings });
    Web::Fetch::Engine::FetchId fetch_id { 1 };
    controller->set_started_fetch(fetch_id, *agent.fetch_executor);

    Web::Fetch::Engine::FetchEngineRecords records { make<Web::Fetch::Engine::FetchEngineRecords::Agent>() };
    auto event_sink = make<FetchEventSink>(*controller);
    auto engine_record = records.start(fetch_id, move(event_sink), Web::Fetch::Engine::NetworkActivityObservers::create());
    Web::Fetch::Engine::Event::ResponseDelivery delivery {
        .response = move(response),
        .body = move(body),
        .timing_seed = {},
        .manual_redirect = {},
    };
    engine_record->main_fetch_hands_over(move(delivery));
    harness.run_tasks_until(GC::create_function(heap, GC::captures(record), [](auto& record) { return record->calls.size() == 3; }));
    return record;
}

TEST_CASE(a_delivered_response_runs_the_algorithms_in_order_over_the_body_it_was_delivered_with)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    using Web::Fetch::Engine::Delivered;
    using Web::Fetch::Engine::NonNullLocalBodyHandle;
    auto expected_calls = Vector<StringView> { "process response"sv, "process response end-of-body"sv, "process response consume body"sv };

    // A body of bytes, which stays in the response.
    auto bytes = MUST(Core::ImmutableBytes::copy("bytes"sv.bytes()));
    auto response_with_bytes = Response::create();
    response_with_bytes->set_body(Web::Fetch::Infrastructure::ResponseBody::from_bytes(bytes));
    auto over_bytes = deliver_to_a_fetch(harness, response_with_bytes, Delivered<NonNullLocalBodyHandle> { bytes });
    EXPECT_EQ(over_bytes->calls, expected_calls);
    VERIFY(over_bytes->responses.size() == 1);
    EXPECT_EQ(over_bytes->responses[0]->record().ptr(), response_with_bytes.ptr());
    VERIFY(over_bytes->consumed_bytes.has_value());
    EXPECT_EQ(*over_bytes->consumed_bytes, MUST(ByteBuffer::copy("bytes"sv.bytes())));

    // A body in a channel, which the response no longer holds.
    auto channel = FetchByteChannel::create({ .low = 16, .high = 64 }, adopt_ref(*new IgnoringProducerSink));
    EXPECT_EQ(channel->write(MUST(Core::ImmutableBytes::copy("channel"sv.bytes()))), FetchByteChannel::WriteResult::Accepted);
    (void)channel->close();
    auto response_with_channel = Response::create();
    response_with_channel->set_body(Web::Fetch::Infrastructure::ResponseBody { Web::Fetch::Infrastructure::ResponseBody::ReadThroughStream {}, 7 });
    auto over_channel = deliver_to_a_fetch(harness, response_with_channel, Delivered<NonNullLocalBodyHandle> { channel });
    EXPECT_EQ(over_channel->calls, expected_calls);
    VERIFY(over_channel->responses.size() == 1);
    EXPECT_EQ(over_channel->responses[0]->record().ptr(), response_with_channel.ptr());
    VERIFY(over_channel->consumed_bytes.has_value());
    EXPECT_EQ(*over_channel->consumed_bytes, MUST(ByteBuffer::copy("channel"sv.bytes())));
}

// The fetches of a data: URL and of a network error have no live load at their handover, and end right after it.
TEST_CASE(a_fetch_with_no_live_load_at_its_handover_ends_after_its_response_reaches_the_agent)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    auto& heap = GC::Heap::the();
    auto record = make_ref_counted<AlgorithmCalls>();
    auto run_until_responses = [&](size_t count) {
        harness.run_tasks_until(GC::create_function(heap, GC::captures(record, count), [](auto& record, auto& count) { return record->responses.size() == count; }));
    };

    auto data_request = harness.create_request_for("data:text/plain,hello"sv);
    (void)harness.fetch(data_request, recording_responses(heap, record));
    harness.run_until_step(commands, "end of fetch 1"sv);
    run_until_responses(1);

    auto network_error_request = harness.create_request();
    (void)harness.fetch(network_error_request, recording_responses(heap, record));
    harness.run_until_step(commands, "end of fetch 2"sv);
    run_until_responses(2);

    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "end of fetch 1", "start fetch 2", "end of fetch 2" }));
    VERIFY(record->responses.size() == 2);
    EXPECT(!record->responses[0]->is_network_error());
    EXPECT(record->responses[1]->is_network_error());
}

TEST_CASE(a_fetch_stopped_before_its_response_runs_no_algorithm_but_its_request_is_done)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;

    auto& heap = GC::Heap::the();
    auto record = make_ref_counted<AlgorithmCalls>();
    FetchAlgorithms::Input input { Web::Fetch::Engine::BodyIntent::ConsumeForCallback };
    input.process_response = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView>) { ++record->call_count; });
    input.process_response_end_of_body = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView>) { ++record->call_count; });
    input.process_response_consume_body = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView>, FetchAlgorithms::BodyBytes) { ++record->call_count; });

    auto request = harness.create_request();
    auto controller = harness.fetch(request, move(input));
    controller->stop_fetch();
    harness.run_tasks_until(GC::create_function(heap, GC::captures(request), [](auto& request) { return request->done(); }));

    EXPECT_EQ(record->call_count, 0u);
    EXPECT(request->done());
}

TEST_CASE(a_stop_leaves_the_algorithms_for_the_next_fetch)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;

    auto& heap = GC::Heap::the();
    auto record = make_ref_counted<AlgorithmCalls>();
    FetchAlgorithms::Input input { Web::Fetch::Engine::BodyIntent::ConsumeForCallback };
    input.process_response = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView>) { ++record->call_count; });
    input.process_response_end_of_body = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView>) { ++record->call_count; });
    input.process_response_consume_body = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView>, FetchAlgorithms::BodyBytes) { ++record->call_count; });
    auto algorithms = FetchAlgorithms::create(move(input));

    auto stopped_request = harness.create_request();
    harness.fetch_with(stopped_request, algorithms)->stop_fetch();
    harness.run_tasks_until(GC::create_function(heap, GC::captures(stopped_request), [](auto& stopped_request) { return stopped_request->done(); }));
    EXPECT_EQ(record->call_count, 0u);

    // A stop empties the stopped fetch's algorithms, not the caller's.
    auto request = harness.create_request();
    (void)harness.fetch_with(request, algorithms);
    harness.run_tasks_until(GC::create_function(heap, GC::captures(record), [](auto& record) { return record->call_count == 3; }));
    EXPECT_EQ(record->call_count, 3u);
}

namespace {

// A fetch that has run to its end, with a response body whose transport the fetch's engine record keeps.
struct FetchWithBody {
    GC::Root<FetchController> controller;
    NonnullRefPtr<FetchParams const> fetch_params;
    NonnullRefPtr<NetworkBodyPump> body_pump;
    NonnullRefPtr<WholeBodyTransport> transport;
};

}

static FetchWithBody fetch_with_a_body(FetchHarness const& harness)
{
    auto started = harness.record_started_fetches();
    auto request = harness.create_request();
    auto controller = GC::make_root(harness.fetch(request, FetchAlgorithms::Input { Web::Fetch::Engine::BodyIntent::DrainAndDiscard }));
    harness.run_tasks_until(GC::create_function(GC::Heap::the(), GC::captures(request), [](auto& request) { return request->done(); }));
    VERIFY(started->fetch_params.size() == 1);
    auto fetch_params = started->fetch_params.take_first();

    // The case's fetch has run to its end, so another engine's fetch starts the body's load.
    auto body_pump = NetworkBodyPump::create(fetch_params, FetchBodyDeliveryGate::NavigationHold::None);
    auto transport = Web::Fetch::Fetching::create_whole_body_transport(*body_pump->delivery_gate(), *body_pump->channel(), start_a_load_of_another_engine());
    fetch_params->set_body_transport(*transport);
    return { move(controller), move(fetch_params), move(body_pump), move(transport) };
}

// Hands the transport its body, as the network fetch does once the response's headers arrive.
static void deliver_body(FetchWithBody& fetch, WholeBodyTransport::OnData on_data)
{
    fetch.transport->attach_to(*fetch.body_pump->delivery_gate());
    auto body = Core::ImmutableBytes::adopt(MUST(ByteBuffer::copy("hello"sv.bytes())));
    fetch.transport->set_body(move(body), move(on_data));
}

TEST_CASE(each_stop_of_a_started_fetch_reaches_the_engine_for_its_fetch_id)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;

    auto reached = make_ref_counted<ReachedSteps>();
    Web::Fetch::Engine::FetchExecutorServices services {
        .event_loop = Core::EventLoop::current_weak(),
        .known_hsts_host_provider = Web::HTML::surrounding_agent().fetch_executor->known_hsts_host_provider(),
        .authentication_entries = Web::HTML::surrounding_agent().fetch_executor->authentication_entries(),
        .preflight_cache = Web::HTML::surrounding_agent().fetch_executor->preflight_cache(),
    };
    auto fetch_executor = Web::Fetch::Engine::InlineFetchExecutor::create(move(services), make<CommandRecordingEngine>(reached));

    Web::Fetch::Infrastructure::FetchControllerRegistry registry;
    auto create_controller = [&](Optional<u64> fetch_id) {
        auto controller = GC::make_root(FetchController::create(registry));
        if (fetch_id.has_value())
            controller->set_started_fetch(Web::Fetch::Engine::FetchId { *fetch_id }, *fetch_executor);
        return controller;
    };
    auto stopped = create_controller(1);
    auto aborted = create_controller(2);
    auto terminated = create_controller(3);
    auto never_started = create_controller({});

    stopped->stop_fetch();
    {
        Web::HTML::TemporaryExecutionContext execution_context { *harness.settings, Web::HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
        aborted->abort(*harness.settings);
        never_started->abort(*harness.settings);
    }
    terminated->terminate();
    never_started->terminate();
    harness.run_queued_invocations();

    EXPECT_EQ(reached->steps, (Vector<ByteString> { "stop 1", "abort 2", "terminate 3" }));
}

TEST_CASE(a_stop_reaches_the_body_transport_of_the_fetch_before_deliveries_queued_after_it)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;

    auto stopped = fetch_with_a_body(harness);
    auto aborted = fetch_with_a_body(harness);
    auto terminated = fetch_with_a_body(harness);

    stopped.controller->stop_fetch();
    {
        Web::HTML::TemporaryExecutionContext execution_context { *harness.settings, Web::HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
        aborted.controller->abort(*harness.settings);
    }
    terminated.controller->terminate();

    auto reached = make_ref_counted<ReachedSteps>();
    for (auto* fetch : { &stopped, &aborted, &terminated }) {
        deliver_body(*fetch, [reached](Requests::ResponseData) { reached->steps.append("data"); });
        fetch->transport->when_delivered([reached] { reached->steps.append("end"); });
    }
    harness.run_queued_invocations();

    EXPECT(reached->steps.is_empty());
    for (auto* fetch : { &stopped, &aborted, &terminated })
        EXPECT(fetch->body_pump->channel()->peek_up_to(0).state.has<FetchByteChannel::ConsumerCancelled>());
}

TEST_CASE(body_bytes_queued_before_a_stop_are_not_delivered)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;

    auto fetch = fetch_with_a_body(harness);
    deliver_body(fetch, [body_pump = fetch.body_pump](Requests::ResponseData data) { body_pump->handle_network_data(move(data)); });
    fetch.controller->stop_fetch();
    harness.run_queued_invocations();

    auto buffered = fetch.body_pump->channel()->peek_up_to(5);
    EXPECT(buffered.taken.is_empty());
    EXPECT(buffered.state.has<FetchByteChannel::ConsumerCancelled>());
}

static NEVER_INLINE void start_fetch_without_holding_its_controller(FetchHarness const& harness, Request& request, FetchAlgorithms::Input input)
{
    (void)harness.fetch(request, move(input));
}

static NEVER_INLINE void run_a_fetch_whose_controller_nothing_holds()
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;

    auto& heap = GC::Heap::the();
    auto record = make_ref_counted<AlgorithmCalls>();
    FetchAlgorithms::Input input { Web::Fetch::Engine::BodyIntent::ConsumeForCallback };
    input.process_response_consume_body = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView>, FetchAlgorithms::BodyBytes) { record->consumed_body = true; });

    // A worker's script fetch has no fetch record, so only its own steps hold its controller.
    auto request = harness.create_request();
    request->set_destination(Request::Destination::Worker);
    start_fetch_without_holding_its_controller(harness, request, move(input));
    GC::scrub_stack_for_testing();
    harness.run_tasks_until(GC::create_function(heap, GC::captures(record), [](auto& record) {
        GC::Heap::the().collect_garbage();
        return record->consumed_body;
    }));

    EXPECT(record->consumed_body);
}

TEST_CASE(a_fetch_whose_controller_nothing_holds_still_runs_its_algorithms)
{
    GC::scrub_stack_for_testing();
    run_a_fetch_whose_controller_nothing_holds();
}

// The fetch params of a fetch that has run to its end, whose engine record defers work through the agent's executor.
static NonnullRefPtr<FetchParams const> fetch_params_of_a_finished_fetch(FetchHarness const& harness)
{
    auto started = harness.record_started_fetches();
    auto request = harness.create_request();
    auto controller = GC::make_root(harness.fetch(request, FetchAlgorithms::Input { Web::Fetch::Engine::BodyIntent::DrainAndDiscard }));
    harness.run_tasks_until(GC::create_function(GC::Heap::the(), GC::captures(request), [](auto& request) { return request->done(); }));
    VERIFY(started->fetch_params.size() == 1);
    auto fetch_params = started->fetch_params.take_first();
    VERIFY(fetch_params->engine_record());
    return fetch_params;
}

TEST_CASE(a_pending_response_lets_go_of_its_callback_once_the_callback_has_run)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto fetch_params = fetch_params_of_a_finished_fetch(harness);

    auto reached = make_ref_counted<ReachedSteps>();
    auto captured = make_ref_counted<ReachedSteps>();
    auto pending_response = PendingResponse::create(*fetch_params);
    pending_response->when_loaded([reached, captured](NonnullRefPtr<Response>) { reached->steps.append("callback"); });
    pending_response->resolve(Response::create());
    harness.run_tasks_until(GC::create_function(GC::Heap::the(), GC::captures(reached), [](auto& reached) { return !reached->steps.is_empty(); }));

    EXPECT_EQ(reached->steps, (Vector<ByteString> { "callback" }));
    EXPECT_EQ(captured->ref_count(), 1u);
    EXPECT_EQ(pending_response->ref_count(), 1u);
}

TEST_CASE(a_pending_response_never_resolved_is_freed_with_its_last_holder)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto fetch_params = fetch_params_of_a_finished_fetch(harness);

    auto reached = make_ref_counted<ReachedSteps>();
    RefPtr pending_response = PendingResponse::create(*fetch_params);
    pending_response->when_loaded([reached](NonnullRefPtr<Response>) { reached->steps.append("callback"); });
    harness.settle();
    EXPECT_EQ(pending_response->ref_count(), 1u);

    pending_response = nullptr;
    EXPECT_EQ(reached->ref_count(), 1u);
    EXPECT(reached->steps.is_empty());
}

namespace {

// What an upload's algorithms and tasks did, which the test reads once they have run.
struct UploadCalls : RefCounted<UploadCalls> {
    GC_HOLDS_NO_CELL_EDGES;

    Vector<ByteString> calls;
    bool later_task_ran { false };
};

}

// The algorithms of an upload, which record each call.
static FetchAlgorithms::Input upload_algorithms(GC::Heap& heap, NonnullRefPtr<UploadCalls> const& record)
{
    FetchAlgorithms::Input input { Web::Fetch::Engine::BodyIntent::DeliverStreamToConsumerAgent };
    input.process_request_body_chunk_length = GC::create_function(heap, GC::captures(record), [](auto& record, u64 length) { record->calls.append(ByteString::formatted("chunk {}", length)); });
    input.process_request_end_of_body = GC::create_function(heap, GC::captures(record), [](auto& record) { record->calls.append("end of body"); });
    return input;
}

// A request body that only its stream has, which the steps set up before the stream is read.
static FetchAlgorithms::RequestBodyReader create_request_body_reader(Web::HTML::EnvironmentSettingsObject& settings, Function<void(Web::Streams::ReadableStream&)> set_up_stream, GC::Ptr<Web::Streams::PullAlgorithm> pull = {})
{
    Web::HTML::TemporaryExecutionContext execution_context { settings, Web::HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
    auto stream = Web::Streams::ReadableStream::create(settings);
    stream->set_up_with_byte_reading_support(pull);
    set_up_stream(stream);
    auto reader = MUST(stream->get_a_reader());
    return { Web::Fetch::Infrastructure::Body::create(stream), reader };
}

TEST_CASE(a_request_body_runs_its_algorithms_in_fetch_tasks_until_its_end)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;

    auto& heap = GC::Heap::the();
    auto record = make_ref_counted<UploadCalls>();
    auto request = harness.create_request();
    auto controller = harness.fetch(request, upload_algorithms(heap, record));

    FetchEventSink event_sink { controller };
    event_sink.handle_event(RequestBodyProgress { .length = 3 });
    event_sink.handle_event(RequestBodyProgress { .length = 4 });
    event_sink.handle_event(RequestBodyEndOfBody {});
    EXPECT(record->calls.is_empty());

    harness.run_tasks_until(GC::create_function(heap, GC::captures(record), [](auto& record) { return record->calls.size() == 3; }));
    EXPECT_EQ(record->calls, (Vector<ByteString> { "chunk 3", "chunk 4", "end of body" }));
}

TEST_CASE(an_event_after_the_end_of_its_fetch_is_dropped)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;

    auto& heap = GC::Heap::the();
    auto record = make_ref_counted<UploadCalls>();
    auto request = harness.create_request();
    auto controller = harness.fetch(request, upload_algorithms(heap, record));

    FetchEventSink event_sink { controller };
    event_sink.handle_event(RequestBodyProgress { .length = 3 });
    event_sink.handle_event(Web::Fetch::Engine::Event::FetchEnded {});
    event_sink.handle_event(RequestBodyProgress { .length = 4 });
    event_sink.handle_event(RequestBodyEndOfBody {});

    // A task queued after the request body's tasks runs after them.
    controller->queue_fetch_task(GC::create_function(heap, GC::captures(record), [](auto& record) { record->later_task_ran = true; }));
    harness.run_tasks_until(GC::create_function(heap, GC::captures(record), [](auto& record) { return record->later_task_ran; }));

    EXPECT_EQ(record->calls, (Vector<ByteString> { "chunk 3" }));
}

// The end of a fetch drops the wait for the end of its body, and a wait from a handover after the fetch's end.
TEST_CASE(a_fetch_that_has_ended_awaits_the_end_of_no_body)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;

    auto& heap = GC::Heap::the();
    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request();
    auto controller = harness.fetch(request, FetchAlgorithms::Input { Web::Fetch::Engine::BodyIntent::DrainAndDiscard });
    auto steps = GC::create_function(heap, GC::captures(record), [](auto& record, double) { ++record->call_count; });
    controller->when_body_ends(Web::Fetch::Engine::DeliveryId(1), steps);
    FetchEventSink { controller }.handle_event(Web::Fetch::Engine::Event::FetchEnded {});
    controller->when_body_ends(Web::Fetch::Engine::DeliveryId(2), steps);

    for (u64 delivery_id : { 1, 2 })
        controller->did_end_body({ .delivery_id = Web::Fetch::Engine::DeliveryId(delivery_id), .end_time = 1 });
    EXPECT_EQ(record->call_count, 0u);
}

TEST_CASE(a_canceled_fetch_runs_no_algorithm_of_a_non_null_request_body)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;

    auto& heap = GC::Heap::the();
    auto record = make_ref_counted<UploadCalls>();
    auto request = harness.create_request();
    auto controller = harness.fetch(request, upload_algorithms(heap, record));

    FetchEventSink event_sink { controller };
    event_sink.handle_event(RequestBodyProgress { .length = 3 });
    event_sink.handle_event(RequestBodyEndOfBody {});
    controller->terminate();

    // A task queued after the request body's tasks runs after them.
    controller->queue_fetch_task(GC::create_function(heap, GC::captures(record), [](auto& record) { record->later_task_ran = true; }));
    harness.run_tasks_until(GC::create_function(heap, GC::captures(record), [](auto& record) { return record->later_task_ran; }));

    EXPECT(record->later_task_ran);
    EXPECT(record->calls.is_empty());
}

TEST_CASE(the_end_of_a_null_request_body_runs_for_a_fetch_canceled_after_it_is_queued)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;

    auto& heap = GC::Heap::the();
    auto record = make_ref_counted<UploadCalls>();
    auto request = harness.create_request();
    auto controller = harness.fetch(request, upload_algorithms(heap, record));

    FetchEventSink event_sink { controller };
    event_sink.handle_event(RequestBodyEndOfBody { .body_is_null = true });
    controller->terminate();
    EXPECT(record->calls.is_empty());

    harness.run_tasks_until(GC::create_function(heap, GC::captures(record), [](auto& record) { return !record->calls.is_empty(); }));
    EXPECT_EQ(record->calls, (Vector<ByteString> { "end of body" }));
}

TEST_CASE(a_request_body_without_a_source_is_read_from_its_stream_until_its_end)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;

    auto& heap = GC::Heap::the();
    auto record = make_ref_counted<UploadCalls>();
    auto input = upload_algorithms(heap, record);
    input.request_body_reader = create_request_body_reader(*harness.settings, [](auto& stream) {
        MUST(stream.enqueue_bytes("hello"sv.bytes()));
        stream.close();
    });
    auto request = harness.create_request();
    auto controller = harness.fetch(request, move(input));

    FetchEventSink event_sink { controller };
    event_sink.handle_event(ReadRequestBodyStream {});

    harness.run_tasks_until(GC::create_function(heap, GC::captures(record), [](auto& record) { return record->calls.size() == 2; }));
    EXPECT_EQ(record->calls, (Vector<ByteString> { "chunk 5", "end of body" }));
}

TEST_CASE(an_error_from_a_request_body_stream_aborts_or_terminates_the_fetch)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto& settings = *harness.settings;

    auto& heap = GC::Heap::the();
    auto record = make_ref_counted<UploadCalls>();
    auto fetch_with_a_body_stream_errored_with = [&](auto error_stream) {
        auto input = upload_algorithms(heap, record);
        input.request_body_reader = create_request_body_reader(settings, move(error_stream));
        auto request = harness.create_request();
        auto controller = harness.fetch(request, move(input));
        FetchEventSink { controller }.handle_event(ReadRequestBodyStream {});
        return controller;
    };
    auto aborted = fetch_with_a_body_stream_errored_with([](auto& stream) { stream.error(Web::WebIDL::AbortError::create("The body was aborted"_utf16)); });
    auto terminated = fetch_with_a_body_stream_errored_with([](auto& stream) { stream.error_with_type_error("The body failed"_utf16); });

    harness.run_tasks_until(GC::create_function(heap, GC::captures(aborted, terminated), [](auto& aborted, auto& terminated) {
        return aborted->state() != FetchController::State::Ongoing && terminated->state() != FetchController::State::Ongoing;
    }));
    EXPECT_EQ(aborted->state(), FetchController::State::Aborted);
    EXPECT_EQ(terminated->state(), FetchController::State::Terminated);
    EXPECT(record->calls.is_empty());
}

// The network step reads a request body from its stream, whose pull aborts the fetch and pauses the event loop until
// the fetch has ended.
TEST_CASE(a_request_body_stream_that_aborts_its_fetch_while_the_network_step_reads_it_ends_the_fetch_once)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto& heap = GC::Heap::the();
    auto pull = GC::create_function(heap, GC::captures(harness.settings, commands), [](auto& settings, auto& commands) {
        find_controller(*token_of_fetch_for("/pulled"sv))->abort(*settings);
        auto pause = Web::HTML::main_thread_event_loop().pause(Web::HTML::EventLoop::UpdateTheRendering::No);
        auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(10), [] { });
        deadline->start();
        Core::EventLoop::current().spin_until([&] { return commands->steps.contains_slow("end of fetch 1"sv) || !deadline->is_active(); });
        return Web::WebIDL::create_resolved_promise_for(*settings);
    });
    auto record = make_ref_counted<AlgorithmCalls>();
    auto input = recording_responses(heap, record);
    input.request_body_reader = create_request_body_reader(*harness.settings, [](auto&) { }, pull);
    auto request = harness.create_request_for("http://127.0.0.1:8000/pulled"sv);
    request->set_method("POST"sv);
    request->set_body(Web::Fetch::Infrastructure::FetchBody {});
    auto controller = GC::make_root(harness.fetch(request, move(input)));

    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.settle();

    // The network step sends nothing more once the fetch has ended inside it.
    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "abort 1", "end of fetch 1" }));
    EXPECT_EQ(request_server.messages(), (Vector<ByteString> { "start 0 POST /pulled", "stop 0" }));
    EXPECT(record->responses.is_empty());
    EXPECT(!is_rooted(controller->token()));
}

TEST_CASE(the_stream_of_a_request_body_sent_from_its_source_is_read_to_its_end_and_runs_no_algorithm)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;

    auto& heap = GC::Heap::the();
    auto fetch_with_a_body_stream = [&](NonnullRefPtr<UploadCalls> const& record) {
        auto input = upload_algorithms(heap, record);
        input.request_body_reader = create_request_body_reader(*harness.settings, [](auto& stream) {
            MUST(stream.enqueue_bytes("hel"sv.bytes()));
            MUST(stream.enqueue_bytes("lo"sv.bytes()));
            stream.close();
        });
        auto request = harness.create_request();
        return harness.fetch(request, move(input));
    };
    auto drained = make_ref_counted<UploadCalls>();
    auto drained_controller = fetch_with_a_body_stream(drained);
    auto drained_stream = drained_controller->algorithms()->request_body_reader()->body->stream();
    FetchEventSink { drained_controller }.handle_event(RequestBodySentFromSource {});

    auto read = make_ref_counted<UploadCalls>();
    auto read_controller = fetch_with_a_body_stream(read);
    FetchEventSink { read_controller }.handle_event(ReadRequestBodyStream {});

    // The read stream's last task runs after every task of the drained stream.
    harness.run_tasks_until(GC::create_function(heap, GC::captures(read), [](auto& read) { return read->calls.size() == 3; }));
    EXPECT_EQ(read->calls, (Vector<ByteString> { "chunk 3", "chunk 2", "end of body" }));
    EXPECT(drained_stream->is_closed());
    EXPECT(drained->calls.is_empty());
}

namespace {

// A load over HTTP without a RequestServer fails as it starts, so the fetch sends no network request.
struct ResourceLoaderWithoutRequestServer {
    explicit ResourceLoaderWithoutRequestServer(GC::Heap& heap)
    {
        Web::ResourceLoader::initialize(heap);
    }

    ~ResourceLoaderWithoutRequestServer()
    {
        Web::ResourceLoader::shut_down();
    }
};

}

TEST_CASE(a_request_body_sent_without_a_network_request_is_one_chunk_before_the_response)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    ResourceLoaderWithoutRequestServer resource_loader { GC::Heap::the() };

    auto& heap = GC::Heap::the();
    auto record = make_ref_counted<UploadCalls>();
    auto input = upload_algorithms(heap, record);
    input.process_response = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView> response) {
        record->calls.append(response->is_network_error() ? "network error" : "response");
    });

    auto request = harness.create_request_for("http://127.0.0.1:8000/"sv);
    request->set_method("POST");
    request->set_body(MUST(ByteBuffer::copy("hello"sv.bytes())));
    (void)harness.fetch(request, move(input));

    harness.run_tasks_until(GC::create_function(heap, GC::captures(record), [](auto& record) { return record->calls.size() == 3; }));
    EXPECT_EQ(record->calls, (Vector<ByteString> { "chunk 5", "end of body", "network error" }));
}

TEST_CASE(a_request_body_sent_without_a_network_request_has_its_stream_read_to_its_end)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    ResourceLoaderWithoutRequestServer resource_loader { GC::Heap::the() };

    auto& heap = GC::Heap::the();
    auto record = make_ref_counted<UploadCalls>();
    auto input = upload_algorithms(heap, record);
    input.process_response = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView> response) {
        record->calls.append(response->is_network_error() ? "network error" : "response");
    });
    input.request_body_reader = create_request_body_reader(*harness.settings, [](auto& stream) {
        MUST(stream.enqueue_bytes("hello"sv.bytes()));
        stream.close();
    });
    auto stream = input.request_body_reader->body->stream();

    auto request = harness.create_request_for("http://127.0.0.1:8000/"sv);
    request->set_method("POST");
    request->set_body(MUST(ByteBuffer::copy("hello"sv.bytes())));
    (void)harness.fetch(request, move(input));

    harness.run_tasks_until(GC::create_function(heap, GC::captures(record), [](auto& record) { return record->calls.size() == 3; }));
    EXPECT_EQ(record->calls, (Vector<ByteString> { "chunk 5", "end of body", "network error" }));
    EXPECT(stream->is_closed());
}

TEST_CASE(a_null_request_body_ends_before_the_response)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    ResourceLoaderWithoutRequestServer resource_loader { GC::Heap::the() };

    auto& heap = GC::Heap::the();
    auto record = make_ref_counted<UploadCalls>();
    auto input = upload_algorithms(heap, record);
    input.process_response = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView> response) {
        record->calls.append(response->is_network_error() ? "network error" : "response");
    });

    auto request = harness.create_request_for("http://127.0.0.1:8000/"sv);
    (void)harness.fetch(request, move(input));

    harness.run_tasks_until(GC::create_function(heap, GC::captures(record), [](auto& record) { return record->calls.size() == 2; }));
    EXPECT_EQ(record->calls, (Vector<ByteString> { "end of body", "network error" }));
}

namespace {

// A navigation body adopted from a RequestServer that the test stands in for. The commands posted to the agent's
// executor are recorded, and reach a fetch engine only when the test applies them.
class AdoptedNavigationBody {
public:
    explicit AdoptedNavigationBody(FetchHarness const& harness)
        : m_harness(harness)
        , m_request_server(harness)
    {
        auto& agent = Web::HTML::surrounding_agent();
        Web::Fetch::Engine::FetchExecutorServices services {
            .event_loop = Core::EventLoop::current_weak(),
            .known_hsts_host_provider = agent.fetch_executor->known_hsts_host_provider(),
            .authentication_entries = agent.fetch_executor->authentication_entries(),
            .preflight_cache = agent.fetch_executor->preflight_cache(),
        };
        auto recording_engine = make<CommandRecordingEngine>(commands, m_posted_commands);
        agent.fetch_executor = Web::Fetch::Engine::InlineFetchExecutor::create(move(services), move(recording_engine));
        m_engine_executor = Web::Fetch::Fetching::create_inline_fetch_executor(agent.network_activity_observers);

        auto on_network_settled = GC::create_function(GC::Heap::the(), GC::captures(settled), [](auto& settled, Optional<StringView> error) {
            settled->steps.append(error.has_value() ? ByteString { *error } : ByteString { "completed"sv });
        });
        Requests::RequestTransferLeaseKey transfer_lease { .source_client_id = 2, .source_request_id = 3 };
        auto body = Web::Fetch::Fetching::adopt_navigation_response_body(*harness.settings, *response, {}, transfer_lease, nullptr, on_network_settled, nullptr);
        VERIFY(body);
        m_body = GC::make_root(*body);
    }

    NetworkTransportHandle& handle() const { return *response->network_transport()->handle; }
    FetchByteChannel::TakeResult peek_body(u64 limit) const { return response->network_transport()->body_channel->peek_up_to(limit); }

    // Sends the message as RequestServer, and runs the agent's tasks until the body's request has received it.
    void receive(IPC::MessageBuffer message)
    {
        m_request_server.send(move(message));
        auto marker = ByteString::formatted("received {}", ++m_received_count);
        auto request_id = handle().request_id().value();
        auto marker_message = MUST(Messages::RequestClient::HeadersBecameAvailable::static_encode(request_id, URL::about_blank(), Vector<HTTP::Header> {}, Optional<u32> {}, Optional<String> {}, Requests::CacheState::NotCached, marker, false));
        m_request_server.send(move(marker_message));

        auto weak_handle = handle().make_weak_ptr<NetworkTransportHandle>();
        m_harness.run_tasks_until(GC::create_function(GC::Heap::the(), GC::captures(weak_handle, marker), [](auto& weak_handle, auto& marker) {
            auto handle = weak_handle.strong_ref();
            return handle && handle->http_version() == marker;
        }));
    }

    // Sends RequestFinished as RequestServer, and runs the agent's tasks until the body's request has received it.
    void finish_request()
    {
        auto request_id = handle().request_id().value();
        m_request_server.send(MUST(Messages::RequestClient::RequestFinished::static_encode(request_id, 0, Requests::RequestTimingInfo {}, Optional<Requests::NetworkError> {})));

        auto weak_handle = handle().make_weak_ptr<NetworkTransportHandle>();
        m_harness.run_tasks_until(GC::create_function(GC::Heap::the(), GC::captures(weak_handle), [](auto& weak_handle) {
            auto handle = weak_handle.strong_ref();
            return !handle || handle->request()->is_finished();
        }));
    }

    // Hands the commands posted so far to a fetch engine, and runs them.
    void apply_posted_commands()
    {
        m_harness.run_queued_invocations();
        for (auto& command : m_posted_commands->commands)
            m_engine_executor->post(move(command));
        m_posted_commands->commands.clear();
        m_harness.run_queued_invocations();
    }

    ByteString describe(TransportControl::Operation const& operation) const
    {
        return describe_transport_control(operation, handle().id());
    }

    NonnullRefPtr<ReachedSteps> commands { make_ref_counted<ReachedSteps>() };
    NonnullRefPtr<ReachedSteps> settled { make_ref_counted<ReachedSteps>() };
    NonnullRefPtr<Web::Fetch::Infrastructure::Response> response { Web::Fetch::Infrastructure::Response::create() };

private:
    FetchHarness const& m_harness;
    StandInRequestServer m_request_server;
    NonnullRefPtr<PostedCommands> m_posted_commands { make_ref_counted<PostedCommands>() };
    RefPtr<Web::Fetch::Engine::FetchExecutor> m_engine_executor;
    GC::Root<Web::Fetch::Infrastructure::Body> m_body;
    u64 m_received_count { 0 };
};

}

TEST_CASE(an_adopted_navigation_body_completes_when_its_request_finishes)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    AdoptedNavigationBody adopted { harness };

    adopted.finish_request();
    EXPECT_EQ(adopted.settled->steps, (Vector<ByteString> { "completed" }));
    EXPECT(adopted.peek_body(0).state.has<FetchByteChannel::Closed>());
    EXPECT_EQ(adopted.commands->steps, (Vector<ByteString> { "navigation body adopted" }));
}

TEST_CASE(a_stop_of_an_adopted_navigation_body_is_reported_as_it_is_requested_and_once)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    AdoptedNavigationBody adopted { harness };

    adopted.handle().post_stop();
    EXPECT_EQ(adopted.settled->steps, (Vector<ByteString> { "Transferred navigation response was stopped" }));

    // The stop reaches the request, whose teardown ends the body.
    adopted.apply_posted_commands();
    EXPECT_EQ(adopted.settled->steps, (Vector<ByteString> { "Transferred navigation response was stopped" }));
    EXPECT(adopted.peek_body(0).state.has<FetchByteChannel::ConsumerCancelled>());
    auto stop = adopted.describe(TransportControl::StopTransport {});
    EXPECT_EQ(adopted.commands->steps, (Vector<ByteString> { "navigation body adopted", stop }));
}

TEST_CASE(an_adopted_navigation_body_whose_request_finishes_before_a_requested_stop_reaches_it_ends_as_stopped_once)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    AdoptedNavigationBody adopted { harness };

    adopted.handle().post_stop();
    adopted.finish_request();
    EXPECT(adopted.peek_body(0).state.has<FetchByteChannel::ConsumerCancelled>());

    // The stop reaches the request once it has finished.
    adopted.apply_posted_commands();
    EXPECT_EQ(adopted.settled->steps, (Vector<ByteString> { "Transferred navigation response was stopped" }));
    EXPECT(adopted.peek_body(0).state.has<FetchByteChannel::ConsumerCancelled>());
}

TEST_CASE(a_stop_requested_after_an_adopted_navigation_body_ended_reports_nothing)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    AdoptedNavigationBody adopted { harness };

    adopted.finish_request();
    adopted.handle().post_stop();
    adopted.apply_posted_commands();
    EXPECT_EQ(adopted.settled->steps, (Vector<ByteString> { "completed" }));
    EXPECT(adopted.peek_body(0).state.has<FetchByteChannel::Closed>());
}

TEST_CASE(an_adopted_navigation_body_takes_none_of_its_data_once_its_stop_is_requested)
{
    auto const payload = "adopted body bytes"sv;
    auto const path = ByteString::formatted("{}/TestFetchAlgorithms-{:016x}", Core::StandardPaths::tempfile_directory(), get_random<u64>());
    {
        auto file = MUST(Core::File::open(path, Core::File::OpenMode::Write | Core::File::OpenMode::MustBeNew));
        MUST(file->write_until_depleted(payload.bytes()));
    }
    // A file that is still mapped cannot be removed on Windows, so this runs last, once the request has unmapped it.
    ScopeGuard remove_file = [&path] { MUST(FileSystem::remove(path, FileSystem::RecursionMode::Disallowed)); };

    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    AdoptedNavigationBody adopted { harness };

    // The body flows, as once its document is created.
    adopted.response->network_transport()->body_delivery_gate->release_hold();
    adopted.handle().post_stop();

    auto request_id = adopted.handle().request_id().value();
    auto file = IPC::File::adopt_file(MUST(Core::File::open(path, Core::File::OpenMode::Read)));
    adopted.receive(MUST(Messages::RequestClient::RequestBodyFileAvailable::static_encode(request_id, file, 0, payload.length())));
    auto buffered = adopted.peek_body(payload.length());
    EXPECT(buffered.taken.is_empty());
    EXPECT(buffered.state.has<FetchByteChannel::Open>());

    adopted.finish_request();
    harness.run_queued_invocations();
    EXPECT(adopted.peek_body(0).state.has<FetchByteChannel::ConsumerCancelled>());
}

TEST_CASE(an_adopted_navigation_body_posts_its_controls_to_the_executor_that_adopted_it)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    AdoptedNavigationBody adopted { harness };

    // Change the agent's current executor after adoption, before the queued adoption command runs.
    auto replacement_commands = harness.record_commands();
    adopted.response->resume_body_delivery();
    EXPECT(Web::HTML::stop_body_delivery(NonnullRefPtr { adopted.handle() }));
    EXPECT_EQ(adopted.settled->steps, (Vector<ByteString> { "Transferred navigation response was stopped" }));

    harness.run_queued_invocations();
    EXPECT(replacement_commands->steps.is_empty());
    auto release = adopted.describe(TransportControl::ReleaseNavigationHold {});
    auto stop = adopted.describe(TransportControl::StopTransport {});
    EXPECT_EQ(adopted.commands->steps, (Vector<ByteString> { "navigation body adopted", release, stop }));
}

static Requests::RequestTimingInfo finished_timing_info(i64 microseconds)
{
    return {
        .domain_lookup_start_microseconds = microseconds,
        .domain_lookup_end_microseconds = microseconds + 1000,
        .connect_start_microseconds = microseconds + 2000,
        .connect_end_microseconds = microseconds + 3000,
        .request_start_microseconds = microseconds + 4000,
        .response_start_microseconds = microseconds + 5000,
        .encoded_body_size = 1234,
    };
}

static void run_until_encoded_size(FetchHarness const& harness, NonnullRefPtr<Response const> const& response, u64 encoded_size)
{
    harness.run_tasks_until(GC::create_function(GC::Heap::the(), GC::captures(response, encoded_size), [](auto& response, auto& encoded_size) { return response->body_info().encoded_size == encoded_size; }));
}

namespace {

// A fetch whose response has been handed over while its body still arrives from the stand-in RequestServer.
struct DeliveredBody {
    GC::Root<FetchController> controller;
    NonnullRefPtr<Response const> response;
    Web::Fetch::Engine::DeliveryId delivery_id;
    u64 request_id { 0 };
};

}

static DeliveredBody deliver_a_body(FetchHarness const& harness, StandInRequestServer& request_server, StringView url, Optional<Request::InitiatorType> initiator_type = {})
{
    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for(url);
    request->set_initiator_type(initiator_type);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    auto request_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(request_id, 200);
    harness.run_until_responses(record, 1);
    auto response = record->responses[0]->record()->unsafe_response();
    auto delivery_id = response->network_transport()->body_channel->delivery_id();
    VERIFY(delivery_id.has_value());
    return { move(controller), move(response), *delivery_id, request_id };
}

// Reports the end of the delivered body as the engine would once the body had arrived whole.
static void report_end_of_body(DeliveredBody const& delivered)
{
    EndOfBody end_of_body {
        .delivery_id = delivered.delivery_id,
        .end_time = 1,
    };
    FetchEventSink event_sink { *delivered.controller };
    event_sink.handle_event(move(end_of_body));
}

// A request whose response main fetch reads whole, to check its integrity, before handing it over.
static NonnullRefPtr<Request> create_request_checked_for_integrity(FetchHarness const& harness, StringView url)
{
    auto request = harness.create_request_for(url);
    request->set_mode(Request::Mode::CORS);
    // The digest of an empty body.
    request->set_integrity_metadata("sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU="_utf16);
    return request;
}

TEST_CASE(a_body_that_ends_before_its_response_is_handed_over_gets_its_sizes_from_its_pump)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    StandInRequestServer request_server { harness };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = create_request_checked_for_integrity(harness, "http://127.0.0.1:8000/ended-before-handover"sv);
    (void)harness.fetch(request, recording_responses(GC::Heap::the(), record));
    auto request_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(request_id, 200, { { "Access-Control-Allow-Origin"sv, "*"sv } });
    request_server.send_finished(request_id, finished_timing_info(1000));
    harness.run_until_responses(record, 1);

    auto response = record->responses[0]->record()->unsafe_response();
    EXPECT_EQ(response->body_info().encoded_size, 1234u);
    EXPECT(!response->network_transport()->body_channel->delivery_id().has_value());
}

TEST_CASE(a_body_that_ends_after_its_response_is_handed_over_gets_its_sizes_from_its_end)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    StandInRequestServer request_server { harness };

    auto delivered = deliver_a_body(harness, request_server, "http://127.0.0.1:8000/ended-after-handover"sv);
    EXPECT_EQ(delivered.response->body_info().encoded_size, 0u);

    request_server.send_finished(delivered.request_id, finished_timing_info(1000));
    run_until_encoded_size(harness, delivered.response, 1234);
    EXPECT_EQ(delivered.response->body_info().encoded_size, 1234u);
}

TEST_CASE(a_body_that_ends_after_its_response_is_handed_over_reports_the_end_time_of_its_end)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    StandInRequestServer request_server { harness };

    auto delivered = deliver_a_body(harness, request_server, "http://127.0.0.1:8000/reported"sv, Request::InitiatorType::Fetch);
    report_end_of_body(delivered);

    auto agent_timing_info = delivered.controller->control_block().agent_timing_info();
    VERIFY(agent_timing_info);
    EXPECT_EQ(agent_timing_info->end_time(), 1);
    EXPECT_EQ(delivered.controller->control_block().end_time(), 1);
}

TEST_CASE(a_fetch_stopped_while_it_looks_up_a_known_hsts_host_is_stopped_once_it_starts)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };
    request_server.hold_known_hsts_host_lookups();

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for("http://looked-up.test:8000/"sv);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    request_server.wait_for_known_hsts_host_lookup();
    EXPECT(commands->steps.is_empty());

    controller->stop_fetch();
    request_server.answer_known_hsts_host_lookups(false);
    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.settle();

    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "stop 1", "end of fetch 1" }));
    EXPECT(record->responses.is_empty());
    EXPECT_EQ(request_server.messages(), (Vector<ByteString> { "start 0 GET /", "stop 0" }));
}

TEST_CASE(a_fetch_that_stops_while_it_looks_up_an_authentication_entry_does_not_go_on)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };
    request_server.hold_authentication_entry_lookups();

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for("http://127.0.0.1:8000/needs-credentials"sv);
    request->set_credentials_mode(Request::CredentialsMode::Include);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    auto request_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(request_id, 401, { { "WWW-Authenticate"sv, "Basic realm=\"test\""sv } });
    request_server.wait_for_authentication_entry_lookup();

    controller->stop_fetch();
    harness.run_until_step(commands, "stop 1"sv);
    request_server.answer_authentication_entry_lookups();
    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.settle();

    EXPECT(commands->steps.contains_slow("end of fetch 1"sv));
    EXPECT(record->responses.is_empty());
    for (auto const& message : request_server.messages())
        EXPECT(!message.contains("PromptForCredentials"sv));
}

TEST_CASE(credentials_of_a_url_are_only_stored_once_the_server_accepts_them)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    StandInRequestServer request_server { harness };
    auto& heap = GC::Heap::the();

    // Fetches a URL with credentials, whose server asks for them and then responds with the status.
    auto fetch = [&](u32 status) {
        auto record = make_ref_counted<AlgorithmCalls>();
        auto request = harness.create_request_for("http://user:pass@127.0.0.1:8000/needs-credentials"sv);
        request->set_credentials_mode(Request::CredentialsMode::Include);
        (void)harness.fetch(request, recording_responses(heap, record));
        auto request_id = request_server.wait_for_request("GET"sv);
        request_server.send_headers(request_id, 401, { { "WWW-Authenticate"sv, "Basic realm=\"test\""sv } });
        request_server.send_finished(request_id);

        // NB: A 421 is fetched again on a new connection, by the fetch for the challenge and then by the first fetch.
        auto request_count = status == 421 ? 3 : 1;
        for (auto index = 0; index < request_count; ++index) {
            request_id = request_server.wait_for_request("GET"sv);
            request_server.send_headers(request_id, status);
            request_server.send_finished(request_id);
        }
        harness.run_tasks_until(GC::create_function(heap, GC::captures(request), [](auto& request) { return request->done(); }));
        harness.settle();
    };
    auto stores_the_credentials = [&] {
        return any_of(request_server.messages(), [](auto const& message) { return message.contains("StoreUrlCredentials"sv); });
    };

    fetch(407);
    EXPECT(!stores_the_credentials());
    fetch(421);
    EXPECT(!stores_the_credentials());
    fetch(200);
    EXPECT(stores_the_credentials());
}

TEST_CASE(a_redirect_whose_fetch_stops_while_it_looks_up_a_known_hsts_host_is_not_fetched)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for("http://127.0.0.1:8000/redirects-to-a-looked-up-host"sv);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    auto request_id = request_server.wait_for_request("GET"sv);
    request_server.hold_known_hsts_host_lookups();
    request_server.send_headers(request_id, 302, { { "Location"sv, "http://looked-up.test:8000/"sv } });
    request_server.send_finished(request_id);
    request_server.deliver_sent_messages();
    request_server.wait_for_known_hsts_host_lookup();

    controller->stop_fetch();
    harness.run_until_step(commands, "stop 1"sv);
    request_server.answer_known_hsts_host_lookups(false);
    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.settle();

    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "stop 1", "end of fetch 1" }));
    EXPECT(record->responses.is_empty());
    EXPECT_EQ(request_server.messages(), (Vector<ByteString> { "start 0 GET /redirects-to-a-looked-up-host" }));
}

TEST_CASE(a_stopped_fetch_no_longer_awaits_the_end_of_its_body)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    StandInRequestServer request_server { harness };

    auto delivered = deliver_a_body(harness, request_server, "http://127.0.0.1:8000/stopped"sv, Request::InitiatorType::Fetch);
    delivered.controller->stop_fetch();
    report_end_of_body(delivered);
    EXPECT_NE(delivered.controller->control_block().end_time(), 1);
}

TEST_CASE(a_body_that_fails_or_moves_away_reports_no_end_and_ends_its_fetch)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto failed = deliver_a_body(harness, request_server, "http://127.0.0.1:8000/failed"sv, Request::InitiatorType::Fetch);
    auto transferred = deliver_a_body(harness, request_server, "http://127.0.0.1:8000/transferred"sv, Request::InitiatorType::Fetch);
    EXPECT(is_rooted(failed.controller->token()));
    EXPECT(is_rooted(transferred.controller->token()));
    request_server.send_finished(failed.request_id, finished_timing_info(1000), Requests::NetworkError::IncompleteContent);
    request_server.send_transferred(transferred.request_id);
    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.run_until_step(commands, "end of fetch 2"sv);

    EXPECT(failed.response->network_transport()->body_channel->peek_up_to(0).state.has<FetchByteChannel::Errored>());
    EXPECT(transferred.response->network_transport()->body_channel->peek_up_to(0).state.has<FetchByteChannel::Transferred>());
    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "start fetch 2", "end of fetch 1", "end of fetch 2" }));
    EXPECT(!is_rooted(failed.controller->token()));
    EXPECT(!is_rooted(transferred.controller->token()));

    // The end of each fetch drops the wait for the end of its body.
    report_end_of_body(failed);
    report_end_of_body(transferred);
    EXPECT_NE(failed.controller->control_block().end_time(), 1);
    EXPECT_NE(transferred.controller->control_block().end_time(), 1);
}

TEST_CASE(a_fetch_ends_once_its_response_is_handed_over_and_its_body_has_arrived)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    // The body arrives after the handover.
    auto delivered = deliver_a_body(harness, request_server, "http://127.0.0.1:8000/arrives-after-handover"sv);
    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1" }));
    EXPECT(is_rooted(delivered.controller->token()));
    request_server.send_finished(delivered.request_id, finished_timing_info(1000));
    harness.run_until_step(commands, "end of fetch 1"sv);
    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "end of body of 1", "end of fetch 1" }));
    EXPECT(!is_rooted(delivered.controller->token()));

    // The body arrives before the handover. The fetch is rooted from its start, before the engine runs it.
    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = create_request_checked_for_integrity(harness, "http://127.0.0.1:8000/arrives-before-handover"sv);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    EXPECT(is_rooted(controller->token()));
    auto request_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(request_id, 200, { { "Access-Control-Allow-Origin"sv, "*"sv } });
    request_server.send_finished(request_id, finished_timing_info(1000));
    harness.run_until_responses(record, 1);
    EXPECT(!record->responses[0]->is_network_error());
    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "end of body of 1", "end of fetch 1", "start fetch 2", "end of fetch 2" }));
    EXPECT(!is_rooted(controller->token()));
}

// HTTP-network-or-cache fetch retries a request whose response is a 421 on a new connection, and nothing stops the
// first request.
TEST_CASE(a_fetch_retried_after_a_421_ends_once_the_load_of_its_first_request_has_ended)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for("http://127.0.0.1:8000/misdirected"sv);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    auto first_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(first_id, 421);
    auto retry_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(retry_id, 200);
    harness.run_until_responses(record, 1);
    request_server.send_finished(retry_id);
    harness.run_until_step(commands, "end of body of 1"sv);
    harness.settle();

    // The retry's response is handed over and its body has arrived, but the first request's body still arrives.
    EXPECT_EQ(record->responses[0]->record()->unsafe_response()->status(), 200u);
    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "end of body of 1" }));
    EXPECT(is_rooted(controller->token()));

    request_server.send_finished(first_id);
    harness.run_until_step(commands, "end of fetch 1"sv);
    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "end of body of 1", "end of fetch 1" }));
    EXPECT_EQ(request_server.messages(), (Vector<ByteString> { "start 0 GET /misdirected", "start 1 GET /misdirected" }));
    EXPECT(!is_rooted(controller->token()));
}

TEST_CASE(a_fetch_whose_request_fails_before_its_response_ends_at_the_handover_of_its_network_error)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for("http://127.0.0.1:8000/fails"sv);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    auto request_id = request_server.wait_for_request("GET"sv);
    request_server.send_finished(request_id, {}, Requests::NetworkError::UnableToConnect);
    harness.run_until_responses(record, 1);

    EXPECT(record->responses[0]->is_network_error());
    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "end of fetch 1" }));
    EXPECT(!is_rooted(controller->token()));
}

TEST_CASE(a_cors_preflight_runs_under_the_controller_of_the_fetch_it_is_for)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto& registry = Web::HTML::surrounding_agent().fetch_controller_registry;
    auto controllers_before = registry.controllers();
    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for("http://127.0.0.1:8000/preflighted"sv);
    request->set_mode(Request::Mode::CORS);
    request->set_use_cors_preflight(true);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    auto preflight_id = request_server.wait_for_request("OPTIONS"sv);
    for (auto const& other : registry.controllers()) {
        if (other.ptr() != controller.ptr())
            EXPECT(any_of(controllers_before, [&](auto const& before) { return before.ptr() == other.ptr(); }));
    }
    EXPECT(is_rooted(controller->token()));

    request_server.send_headers(preflight_id, 200, { { "Access-Control-Allow-Origin"sv, "*"sv } });
    auto request_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(request_id, 200, { { "Access-Control-Allow-Origin"sv, "*"sv } });
    request_server.send_finished(request_id);
    harness.run_until_step(commands, "end of fetch 1"sv);
    EXPECT_EQ(request_server.messages(), (Vector<ByteString> { "start 0 OPTIONS /preflighted", "stop 0", "start 1 GET /preflighted" }));
    EXPECT(!is_rooted(controller->token()));
}

TEST_CASE(cors_preflight_cache_entries_are_used_and_cleared_only_in_their_session)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    StandInRequestServer request_server { harness };

    auto origin = URL::Parser::basic_parse("http://127.0.0.1:8001/"sv)->origin();
    harness.document->set_origin(origin);
    harness.document->relevant_settings_object().set_top_level_origin(origin);

    auto& agent = Web::HTML::surrounding_agent();
    auto executor_for_session = [&](NonnullRefPtr<Web::Fetch::Infrastructure::PreflightCache> cache) {
        Web::Fetch::Engine::FetchExecutorServices services {
            .event_loop = Core::EventLoop::current_weak(),
            .known_hsts_host_provider = agent.fetch_executor->known_hsts_host_provider(),
            .authentication_entries = agent.fetch_executor->authentication_entries(),
            .preflight_cache = move(cache),
        };
        return Web::Fetch::Engine::InlineFetchExecutor::create(move(services), make<Web::Fetch::Fetching::FetchEngine>(agent.network_activity_observers, make<Web::Fetch::Engine::FetchEngineRecords::Agent>()));
    };

    auto normal_cache = make_ref_counted<Web::Fetch::Infrastructure::PreflightCache>();
    auto normal = executor_for_session(normal_cache);
    auto another_normal_agent = executor_for_session(normal_cache);
    auto private_session = executor_for_session(make_ref_counted<Web::Fetch::Infrastructure::PreflightCache>());

    auto start_fetch = [&](Web::Fetch::Engine::FetchExecutor& executor) {
        agent.fetch_executor = executor;
        auto request = harness.create_request_for("http://127.0.0.1:8000/session-preflight"sv);
        request->set_mode(Request::Mode::CORS);
        request->set_method("PUT");
        request->set_unsafe_request(true);
        request->header_list()->set({ "X-Test"sv, "1"sv });
        auto calls = make_ref_counted<AlgorithmCalls>();
        (void)harness.fetch(request, recording_responses(GC::Heap::the(), calls));
        return calls;
    };
    auto allow_preflight = [&] {
        auto id = request_server.wait_for_request("OPTIONS"sv);
        Vector<HTTP::Header> headers {
            { "Access-Control-Allow-Origin"sv, "*"sv },
            { "Access-Control-Allow-Methods"sv, "PUT"sv },
            { "Access-Control-Allow-Headers"sv, "X-Test"sv },
            { "Access-Control-Max-Age"sv, "600"sv },
        };
        request_server.send_headers(id, 200, move(headers));
    };
    auto finish_put = [&](AlgorithmCalls& calls, StringView allowed_origin) {
        auto id = request_server.wait_for_request("PUT"sv);
        request_server.send_headers(id, 200, { { "Access-Control-Allow-Origin"sv, allowed_origin } });
        request_server.send_finished(id);
        harness.run_until_responses(calls, 1);
        return !calls.responses[0]->is_network_error();
    };

    auto first = start_fetch(normal);
    allow_preflight();
    EXPECT(finish_put(first, "*"sv));

    auto second = start_fetch(private_session);
    allow_preflight();
    EXPECT(finish_put(second, "*"sv));

    // A CORS error on the actual request clears the private session's cached method and header.
    auto failing = start_fetch(private_session);
    EXPECT(!finish_put(failing, "https://other.example"sv));

    auto shared = start_fetch(another_normal_agent);
    EXPECT(finish_put(shared, "*"sv));

    auto retried = start_fetch(private_session);
    allow_preflight();
    EXPECT(finish_put(retried, "*"sv));
}

// A request torn down before its response arrives leaves main fetch nothing to hand over.
TEST_CASE(a_fetch_stopped_or_aborted_before_its_response_ends_without_a_handover)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto& heap = GC::Heap::the();
    auto record = make_ref_counted<AlgorithmCalls>();
    auto stopped_request = harness.create_request_for("http://127.0.0.1:8000/stopped"sv);
    auto stopped = GC::make_root(harness.fetch(stopped_request, recording_responses(heap, record)));
    (void)request_server.wait_for_request("GET"sv);
    auto aborted_request = harness.create_request_for("http://127.0.0.1:8000/aborted"sv);
    auto aborted = GC::make_root(harness.fetch(aborted_request, recording_responses(heap, record)));
    (void)request_server.wait_for_request("GET"sv);

    EXPECT(is_rooted(stopped->token()));
    EXPECT(is_rooted(aborted->token()));
    harness.with_execution_context([&] {
        stopped->stop_fetch();
        aborted->abort(*harness.settings);
    });
    harness.run_until_step(commands, "end of fetch 2"sv);
    harness.settle();

    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "start fetch 2", "stop 1", "abort 2", "end of fetch 1", "end of fetch 2" }));
    EXPECT_EQ(request_server.messages(), (Vector<ByteString> { "start 0 GET /stopped", "start 1 GET /aborted", "stop 0", "stop 1" }));
    EXPECT(record->responses.is_empty());
    EXPECT(!is_rooted(stopped->token()));
    EXPECT(!is_rooted(aborted->token()));
}

// Starts a preload of the URL, as a Link header does.
static NEVER_INLINE Web::Fetch::Infrastructure::FetchControllerToken start_preload(FetchHarness const& harness, StringView url)
{
    auto headers = HTTP::HeaderList::create({ { "Link"sv, ByteString::formatted("<{}>; rel=preload; as=fetch", url) } });
    harness.with_execution_context([&] {
        Web::HTML::process_link_headers(*harness.document, move(headers), harness.document->url(), Web::HTML::LinkHeaderPhase::PreMedia);
    });
    return harness.settings->fetch_group().last()->fetch_controller()->token();
}

// A request that a preload of the URL gives its response to.
static NonnullRefPtr<Request> create_request_for_preload(FetchHarness const& harness, StringView url)
{
    auto request = Web::HTML::create_potential_CORS_request(URL::Parser::basic_parse(url).release_value(), {}, Web::HTML::CORSSettingAttribute::NoCORS);
    request->set_client(harness.settings->address());
    return request;
}

static void run_until_handed_over(FetchHarness const& harness, Web::Fetch::Infrastructure::FetchControllerToken token)
{
    auto controller = find_controller(token);
    VERIFY(controller);
    harness.run_tasks_until(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *controller }), [](auto& controller) { return was_handed_over(*controller); }));
}

// The waiting fetch is the test's second. Its main fetch waits for the preload once the engine has started it.
static void run_until_waiting_for_preload(FetchHarness const& harness, NonnullRefPtr<ReachedSteps> const& commands)
{
    harness.run_until_step(commands, "start fetch 2"sv);
}

TEST_CASE(a_fetch_waiting_for_a_preload_is_resumed_by_its_engine)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    (void)start_preload(harness, "http://127.0.0.1:8000/preloaded"sv);
    auto preload_id = request_server.wait_for_request("GET"sv);

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = create_request_for_preload(harness, "http://127.0.0.1:8000/preloaded"sv);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    run_until_waiting_for_preload(harness, commands);
    EXPECT(is_rooted(controller->token()));

    // The preload's response reaches the engine, which resumes main fetch with it.
    request_server.send_headers(preload_id, 200);
    request_server.send_finished(preload_id);
    harness.run_until_responses(record, 1);
    EXPECT(!record->responses[0]->is_network_error());
    harness.run_until_step(commands, "end of fetch 2"sv);
    EXPECT(commands->steps.contains_slow("preload response resolved 2"sv));
    EXPECT(!is_rooted(controller->token()));
}

namespace {

// Gives each fetch it starts a preloaded response candidate that is already a response.
class PreloadedResponseInjector final : public Web::Fetch::Engine::EngineCommandSink {
public:
    PreloadedResponseInjector(NonnullRefPtr<ReachedSteps> misbehaviors, NonnullRefPtr<Response> preloaded_response)
        : m_engine(Web::HTML::surrounding_agent().network_activity_observers, make<MisbehaviorRecordingAgent>(move(misbehaviors)))
        , m_preloaded_response(move(preloaded_response))
    {
    }

    virtual void attach_to_executor(Web::Fetch::Engine::FetchExecutor& executor) override { m_engine.attach_to_executor(executor); }

    virtual void handle_command(Web::Fetch::Engine::EngineCommand command) override
    {
        if (auto* start = command.get_pointer<Web::Fetch::Engine::Command::StartFetch>())
            start->input.main_fetch.fetch_params->set_preloaded_response_candidate(m_preloaded_response);
        m_engine.handle_command(move(command));
    }

private:
    Web::Fetch::Fetching::FetchEngine m_engine;
    NonnullRefPtr<Response> m_preloaded_response;
};

}

// Starts a fetch whose preloaded response has the body, and returns the misbehavior the engine saw.
static NonnullRefPtr<ReachedSteps> fetch_with_a_preloaded_response(FetchHarness const& harness, Web::Fetch::Infrastructure::ResponseBody body, NonnullRefPtr<AlgorithmCalls> const& record)
{
    auto misbehaviors = make_ref_counted<ReachedSteps>();
    auto preloaded_response = Response::create();
    preloaded_response->set_body(move(body));
    harness.run_fetches_on(make<PreloadedResponseInjector>(misbehaviors, preloaded_response));
    (void)harness.fetch(harness.create_request(), recording_responses(GC::Heap::the(), record));
    harness.settle();
    return misbehaviors;
}

TEST_CASE(a_fetch_started_with_a_preloaded_response_whose_body_is_not_all_its_bytes_is_misbehavior)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto record = make_ref_counted<AlgorithmCalls>();

    auto without_bytes = fetch_with_a_preloaded_response(harness, Web::Fetch::Infrastructure::ResponseBody { Core::ImmutableBytes {}, 0 }, record);
    auto shorter = fetch_with_a_preloaded_response(harness, Web::Fetch::Infrastructure::ResponseBody { MUST(Core::ImmutableBytes::copy("preloaded"sv.bytes())), 20 }, record);

    Vector<ByteString> expected { "The agent gave main fetch a preloaded response whose body is not all its bytes" };
    EXPECT_EQ(without_bytes->steps, expected);
    EXPECT_EQ(shorter->steps, expected);
    EXPECT(record->responses.is_empty());
}

TEST_CASE(a_fetch_started_with_a_preloaded_response_with_an_empty_body_hands_it_over)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto record = make_ref_counted<AlgorithmCalls>();

    auto misbehaviors = fetch_with_a_preloaded_response(harness, Web::Fetch::Infrastructure::ResponseBody::from_bytes(MUST(Core::ImmutableBytes::copy({}))), record);

    EXPECT(misbehaviors->steps.is_empty());
    EXPECT_EQ(record->responses.size(), 1u);
    EXPECT(!record->responses[0]->is_network_error());
}

TEST_CASE(a_fetch_aborted_while_it_waits_for_a_preload_ends_there)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    (void)start_preload(harness, "http://127.0.0.1:8000/preloaded"sv);
    auto preload_id = request_server.wait_for_request("GET"sv);

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = create_request_for_preload(harness, "http://127.0.0.1:8000/preloaded"sv);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    run_until_waiting_for_preload(harness, commands);
    harness.with_execution_context([&] { controller->abort(*harness.settings); });
    harness.run_until_step(commands, "end of fetch 2"sv);
    EXPECT(!is_rooted(controller->token()));

    // The preload completes after the fetch has ended, and gives it nothing.
    request_server.send_headers(preload_id, 200);
    request_server.send_finished(preload_id);
    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.settle();
    EXPECT(commands->steps.contains_slow("preload response resolved 2"sv));
    EXPECT(record->responses.is_empty());
}

struct HeldWaitingFetch {
    GC::Root<FetchController> controller;
    Web::Fetch::Infrastructure::FetchControllerToken token;
};

// Starts a fetch of the preload's URL, lets its main fetch wait for the preload, then stops both fetches as a document's
// abort stops them. It runs away from the test's own stack frame, so a conservative scan of it finds no controller.
static NEVER_INLINE HeldWaitingFetch wait_for_a_preload_then_stop_both(FetchHarness const& harness, NonnullRefPtr<ReachedSteps> const& commands, StringView url, Web::Fetch::Infrastructure::FetchControllerToken preload_token, NonnullRefPtr<AlgorithmCalls> const& record)
{
    auto request = create_request_for_preload(harness, url);
    auto controller = harness.fetch(request, recording_responses(GC::Heap::the(), record));
    run_until_waiting_for_preload(harness, commands);
    harness.with_execution_context([&] {
        find_controller(preload_token)->stop_fetch();
        controller->stop_fetch();
    });
    return { GC::make_root(controller), controller->token() };
}

// Both fetches are stopped as a document's abort stops them. The preload's stop cancels its entry, and the waiting
// fetch's own stop ends it before it fetches on its own.
static void stop_a_fetch_waiting_for_a_preload_and_the_preload(bool preload_body_in_flight)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };
    auto& heap = GC::Heap::the();

    auto preload_token = start_preload(harness, "http://127.0.0.1:8000/preloaded"sv);
    auto preload_id = request_server.wait_for_request("GET"sv);
    if (preload_body_in_flight) {
        request_server.send_headers(preload_id, 200);
        run_until_handed_over(harness, preload_token);
    }

    // The test holds the waiting fetch, as its fetch group holds a keepalive fetch.
    auto record = make_ref_counted<AlgorithmCalls>();
    auto waiting = wait_for_a_preload_then_stop_both(harness, commands, "http://127.0.0.1:8000/preloaded"sv, preload_token, record);

    // The waiting fetch ends at its own stop, without a request or a handover.
    harness.run_until_step(commands, "end of fetch 2"sv);
    harness.settle();
    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "start fetch 2", "stop 1", "preload response resolved 2", "stop 2", "end of fetch 1", "end of fetch 2" }));
    EXPECT_EQ(request_server.messages(), (Vector<ByteString> { "start 0 GET /preloaded", "stop 0" }));
    EXPECT(record->responses.is_empty());
    EXPECT(!is_rooted(waiting.token));

    // With nothing else holding the fetch, its engine record leaves the engine's table.
    waiting.controller = {};
    GC::scrub_stack_for_testing();
    harness.run_tasks_until(GC::create_function(heap, GC::captures(harness.records_gone), [](auto& records_gone) {
        GC::Heap::the().collect_garbage();
        return records_gone->steps.contains_slow("2"sv);
    }));
    EXPECT(harness.records_gone->steps.contains_slow("2"sv));
}

TEST_CASE(a_fetch_waiting_for_a_preload_stopped_before_its_response_ends_when_it_is_stopped)
{
    stop_a_fetch_waiting_for_a_preload_and_the_preload(false);
}

TEST_CASE(a_fetch_waiting_for_a_preload_stopped_with_its_body_in_flight_ends_when_it_is_stopped)
{
    stop_a_fetch_waiting_for_a_preload_and_the_preload(true);
}

// A fetch that took the preload's entry, but whose main fetch's earlier steps set a network error, never waits.
TEST_CASE(a_fetch_whose_main_fetch_never_waits_for_its_preload_ignores_the_preload_s_cancellation)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto preload_token = start_preload(harness, "http://127.0.0.1:8000/preloaded"sv);
    (void)request_server.wait_for_request("GET"sv);

    // The fetch's start and the preload's cancellation reach the engine before main fetch hands over its network error.
    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = create_request_for_preload(harness, "http://127.0.0.1:8000/preloaded"sv);
    request->set_local_urls_only(true);
    harness.with_execution_context([&] {
        (void)harness.fetch(request, recording_responses(GC::Heap::the(), record));
        find_controller(preload_token)->stop_fetch();
    });

    harness.run_until_responses(record, 1);
    EXPECT(record->responses[0]->is_network_error());
    harness.run_until_step(commands, "end of fetch 2"sv);
    harness.settle();
    EXPECT(commands->steps.contains_slow("preload response resolved 2"sv));
    EXPECT_EQ(request_server.messages(), (Vector<ByteString> { "start 0 GET /preloaded", "stop 0" }));
}

static void stop_the_preload_a_fetch_waits_for(bool preload_body_in_flight)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto preload_token = start_preload(harness, "http://127.0.0.1:8000/preloaded"sv);
    auto preload_id = request_server.wait_for_request("GET"sv);
    if (preload_body_in_flight) {
        request_server.send_headers(preload_id, 200);
        run_until_handed_over(harness, preload_token);
    }

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = create_request_for_preload(harness, "http://127.0.0.1:8000/preloaded"sv);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    run_until_waiting_for_preload(harness, commands);

    // The preload's stop cancels its entry, and the waiting fetch fetches on its own, and reports its own timing.
    harness.with_execution_context([&] { find_controller(preload_token)->stop_fetch(); });
    EXPECT(!controller->preload_reports_timing());
    auto own_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(own_id, 200);
    request_server.send_finished(own_id);
    harness.run_until_responses(record, 1);
    EXPECT(commands->steps.contains_slow("preload response resolved 2"sv));
    EXPECT(!record->responses[0]->is_network_error());
    harness.run_until_step(commands, "end of fetch 2"sv);
    EXPECT(!is_rooted(controller->token()));
}

TEST_CASE(a_fetch_waiting_for_a_preload_stopped_before_its_response_fetches_on_its_own)
{
    stop_the_preload_a_fetch_waits_for(false);
}

TEST_CASE(a_fetch_waiting_for_a_preload_stopped_with_its_body_in_flight_fetches_on_its_own)
{
    stop_the_preload_a_fetch_waits_for(true);
}

namespace {

// The interceptions the engine offered, in the order it offered them.
struct OfferedInterceptions : RefCounted<OfferedInterceptions> {
    Vector<Web::Fetch::Engine::ContinuationId> ids;
};

// Records the interception each network phase event offers, and ignores every other event.
class InterceptionRecordingEventSink final : public Web::Fetch::Engine::EngineEventSink {
public:
    explicit InterceptionRecordingEventSink(NonnullRefPtr<OfferedInterceptions> offered)
        : m_offered(move(offered))
    {
    }

    virtual void handle_event(Web::Fetch::Engine::EngineEvent event) override
    {
        using Web::Fetch::Engine::Event::FetchNetworkActivity;
        auto const* activity = event.get_pointer<FetchNetworkActivity>();
        if (!activity)
            return;
        activity->activity.visit(
            [&](OneOf<FetchNetworkActivity::BeforeRequestSent, FetchNetworkActivity::ResponseStarted, FetchNetworkActivity::AuthRequired> auto const& phase) {
                if (phase.interception.has_value())
                    m_offered->ids.append(*phase.interception);
            },
            [](auto const&) { });
    }

private:
    NonnullRefPtr<OfferedInterceptions> m_offered;
};

// A fetch's network activity as it reached the Hub.
struct ReportedActivity {
    Web::Fetch::Infrastructure::FetchControllerToken controller;
    Optional<u64> request;
    Web::Fetch::Engine::Event::FetchNetworkActivity activity;
    double end_time { 0 };

    Optional<Web::Fetch::Engine::ContinuationId> interception() const
    {
        using Web::Fetch::Engine::Event::FetchNetworkActivity;
        return activity.activity.visit(
            [](OneOf<FetchNetworkActivity::BeforeRequestSent, FetchNetworkActivity::ResponseStarted, FetchNetworkActivity::AuthRequired> auto const& phase) { return phase.interception; },
            [](auto const&) -> Optional<Web::Fetch::Engine::ContinuationId> { return {}; });
    }

    // The activity as "<kind> <method> <redirect count>", marked if a CORS preflight's or if it offers an interception.
    ByteString description() const
    {
        using Web::Fetch::Engine::Event::FetchNetworkActivity;
        StringBuilder builder;
        activity.activity.visit(
            [&](FetchNetworkActivity::BeforeRequestSent const&) { builder.append("beforeRequestSent"sv); },
            [&](FetchNetworkActivity::ResponseStarted const&) { builder.append("responseStarted"sv); },
            [&](FetchNetworkActivity::AuthRequired const&) { builder.append("authRequired"sv); },
            [&](FetchNetworkActivity::RequestUpdated const&) { builder.append("requestUpdated"sv); },
            [&](FetchNetworkActivity::ResponseCompleted const&) { builder.append("responseCompleted"sv); },
            [&](FetchNetworkActivity::Failed const&) { builder.append("failed"sv); });
        builder.appendff(" {} {}", activity.request.method, activity.request.redirect_count);
        if (activity.cors_preflight_id.has_value())
            builder.append(" preflight"sv);
        if (interception().has_value())
            builder.append(" intercepted"sv);
        if (auto const* failed = activity.activity.get_pointer<FetchNetworkActivity::Failed>())
            builder.appendff(": {}", failed->reason);
        return builder.to_byte_string();
    }
};

// What the fetches reported to the Hub of their network activity.
struct ReportedNetworkActivity : RefCounted<ReportedNetworkActivity> {
    GC_HOLDS_NO_CELL_EDGES;

    struct Report {
        Web::Fetch::Infrastructure::FetchControllerToken controller;
        ByteString description;
    };

    Vector<ReportedActivity> activities;
    // The activities and stops, in the order they were reported.
    Vector<Report> reports;
    Vector<Web::Fetch::Infrastructure::FetchControllerToken> forgotten_controllers;
    Vector<u64> forgotten_requests;

    // The activity and stops of one fetch, which leaves out what fetches of earlier tests report.
    Vector<ByteString> descriptions_of(Web::Fetch::Infrastructure::FetchControllerToken controller) const
    {
        Vector<ByteString> descriptions;
        for (auto const& report : reports) {
            if (report.controller == controller)
                descriptions.append(report.description);
        }
        return descriptions;
    }

    // The request ids under which one fetch reported its activity.
    Vector<Optional<u64>> request_ids_of(Web::Fetch::Infrastructure::FetchControllerToken controller) const
    {
        Vector<Optional<u64>> ids;
        for (auto const& reported : activities) {
            if (reported.controller == controller)
                ids.append(reported.request);
        }
        return ids;
    }

    // The activities of one fetch that offer an interception, in the order they were reported.
    Vector<ReportedActivity> intercepted_of(Web::Fetch::Infrastructure::FetchControllerToken controller) const
    {
        Vector<ReportedActivity> intercepted;
        for (auto const& reported : activities) {
            if (reported.controller == controller && reported.interception().has_value())
                intercepted.append(reported);
        }
        return intercepted;
    }
};

// A WebDriver BiDi session with the given events enabled, that intercepts requests at the given phases and, if any are
// given, URL patterns, and, while it lasts, every fetch of the agent reports its network activity to the record.
class WebDriverBiDiSession {
public:
    WebDriverBiDiSession(NonnullRefPtr<ReportedNetworkActivity> const& reported, Vector<String> enabled_events, Vector<StringView> intercepted_phases = {}, Vector<Web::WebDriver::Network::UrlPattern> url_patterns = {})
    {
        Web::WebDriver::BiDi::set_network_activity_sink({
            .on_activity = [reported](auto controller, auto request, auto activity, auto end_time) {
                ReportedActivity reported_activity { controller, request, move(activity), end_time };
                reported->reports.append({ controller, reported_activity.description() });
                reported->activities.append(move(reported_activity)); },
            .on_stop = [reported](auto controller, auto, auto const& request, auto request_is_done, auto const& error_text, auto) {
                auto redirect_count = request.has_value() ? ByteString::number(request->redirect_count) : ByteString { "none"sv };
                reported->reports.append({ controller, ByteString::formatted("stop {}{}: {}", redirect_count, request_is_done ? " done"sv : ""sv, error_text) }); },
            .on_forget = [reported](auto controller) { reported->forgotten_controllers.append(controller); },
            .on_forget_request = [reported](auto request) { reported->forgotten_requests.append(request); },
        });

        Web::WebDriver::BiDiSessionState session_state;
        session_state.is_active = true;
        session_state.enabled_events = move(enabled_events);
        if (!intercepted_phases.is_empty()) {
            Vector<String> phases;
            for (auto phase : intercepted_phases) {
                session_state.enabled_event_contexts.set(MUST(String::formatted("network.{}", phase)), {});
                phases.append(MUST(String::from_utf8(phase)));
            }
            session_state.network_intercepts.append({ .id = "intercept"_string, .url_patterns = move(url_patterns), .phases = move(phases), .browsing_contexts = {} });
        }
        Web::WebDriver::BiDi::set_session_state(move(session_state));
    }

    ~WebDriverBiDiSession()
    {
        Web::WebDriver::BiDi::set_session_state({});
        Web::WebDriver::BiDi::set_network_activity_sink({});
    }
};

// Answers the interception the activity offers as the Hub answers the WebDriver BiDi command. Returns whether the fetch
// took the answer.
static ErrorOr<bool, Web::WebDriver::Error> answer_interception(FetchHarness const& harness, ReportedActivity const& intercepted, StringView method, JsonObject const& params = {})
{
    auto decision = TRY(Web::WebDriver::BiDi::network_decision_for_command(method, params, intercepted.activity.phase().value()));
    bool was_taken = false;
    harness.with_execution_context([&] {
        was_taken = Web::WebDriver::BiDi::resolve_network_interception(intercepted.controller, intercepted.interception().value(), move(decision));
    });
    return was_taken;
}

// The interceptions the fetch offered, once it offered the given number.
static Vector<ReportedActivity> run_until_intercepted(FetchHarness const& harness, NonnullRefPtr<ReportedNetworkActivity> const& reported, Web::Fetch::Infrastructure::FetchControllerToken controller, size_t count = 1)
{
    auto registry_id = controller.registry_id();
    auto serial = controller.serial();
    harness.run_tasks_until(GC::create_function(GC::Heap::the(), GC::captures(reported, registry_id, serial, count), [](auto& reported, auto& registry_id, auto& serial, auto& count) {
        return reported->intercepted_of({ registry_id, serial }).size() >= count;
    }));
    auto intercepted = reported->intercepted_of(controller);
    VERIFY(intercepted.size() == count);
    return intercepted;
}

}

TEST_CASE(the_fetches_of_a_request_report_its_activity_under_one_id)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;

    auto reported = make_ref_counted<ReportedNetworkActivity>();
    WebDriverBiDiSession session { reported, { "network.beforeRequestSent"_string, "network.fetchError"_string } };

    auto& heap = GC::Heap::the();
    auto record = make_ref_counted<AlgorithmCalls>();
    FetchAlgorithms::Input input { Web::Fetch::Engine::BodyIntent::DrainAndDiscard };
    input.process_response_end_of_body = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView>) { ++record->call_count; });
    auto algorithms = FetchAlgorithms::create(move(input));
    auto run_fetch = [&](Request& request) {
        auto expected_call_count = record->call_count + 1;
        auto controller = harness.fetch_with(request, algorithms)->token();
        harness.run_tasks_until(GC::create_function(heap, GC::captures(record, expected_call_count), [](auto& record, auto& expected_call_count) { return record->call_count == expected_call_count; }));
        VERIFY(record->call_count == expected_call_count);
        auto ids = reported->request_ids_of(controller);
        VERIFY(!ids.is_empty() && ids[0].has_value());
        EXPECT(all_of(ids, [&](auto const& id) { return id == ids[0]; }));
        return controller;
    };
    auto request_id_of = [&](auto controller) { return reported->request_ids_of(controller)[0].value(); };
    // With no RequestServer, an http: fetch reports its request, then a network error.
    RefPtr<Request> request = harness.create_request_for("http://localhost/"sv);
    auto first = run_fetch(*request);
    auto id = request_id_of(first);
    EXPECT_EQ(reported->descriptions_of(first), (Vector<ByteString> { "beforeRequestSent GET 0", "failed GET 0: ResourceLoader is not initialized" }));

    // Fetched again after its first fetch is gone, the request keeps its id, and another request gets one of its own.
    GC::scrub_stack_for_testing();
    auto registry_id = first.registry_id();
    auto serial = first.serial();
    harness.run_tasks_until(GC::create_function(heap, GC::captures(reported, registry_id, serial), [](auto& reported, auto& registry_id, auto& serial) {
        GC::Heap::the().collect_garbage();
        return reported->forgotten_controllers.contains_slow(Web::Fetch::Infrastructure::FetchControllerToken { registry_id, serial });
    }));
    EXPECT(reported->forgotten_controllers.contains_slow(first));
    EXPECT(!reported->forgotten_requests.contains_slow(id));
    EXPECT_EQ(request_id_of(run_fetch(*request)), id);
    auto other_request = harness.create_request_for("http://localhost/"sv);
    EXPECT_NE(request_id_of(run_fetch(other_request)), id);

    // A request that is gone reports so.
    request = nullptr;
    GC::scrub_stack_for_testing();
    harness.run_tasks_until(GC::create_function(heap, GC::captures(reported, id), [](auto& reported, auto& id) {
        GC::Heap::the().collect_garbage();
        return reported->forgotten_requests.contains_slow(id);
    }));
    EXPECT(reported->forgotten_requests.contains_slow(id));
}

TEST_CASE(a_request_that_starts_after_its_fetch_was_stopped_reports_the_stop)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;

    auto reported = make_ref_counted<ReportedNetworkActivity>();
    WebDriverBiDiSession session { reported, { "network.beforeRequestSent"_string, "network.fetchError"_string } };

    auto request = harness.create_request_for("http://localhost/"sv);
    auto controller = harness.fetch(request, FetchAlgorithms::Input { Web::Fetch::Engine::BodyIntent::DrainAndDiscard });
    controller->stop_fetch();
    // A redirect the stopped fetch follows moves its request on to the next redirect count.
    request->set_redirect_count(1);
    harness.run_tasks_until(GC::create_function(GC::Heap::the(), GC::captures(request), [](auto& request) { return request->done(); }));

    EXPECT_EQ(reported->descriptions_of(controller->token()), (Vector<ByteString> { "stop 0: Fetch was stopped", "beforeRequestSent GET 1", "failed GET 1: Fetch was stopped", "failed GET 1: ResourceLoader is not initialized" }));
}

TEST_CASE(a_fetch_whose_request_webdriver_bidi_blocks_ends_once_its_interception_is_answered)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto reported = make_ref_counted<ReportedNetworkActivity>();
    WebDriverBiDiSession session { reported, { "network.beforeRequestSent"_string }, { "beforeRequestSent"sv } };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for("http://127.0.0.1:8000/blocked"sv);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    auto intercepted = run_until_intercepted(harness, reported, controller->token());
    harness.settle();

    // The blocked fetch has started no request, and is rooted while it waits.
    EXPECT_EQ(reported->descriptions_of(controller->token()), (Vector<ByteString> { "beforeRequestSent GET 0 intercepted" }));
    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1" }));
    EXPECT(request_server.messages().is_empty());
    EXPECT(is_rooted(controller->token()));

    EXPECT(!answer_interception(harness, intercepted[0], "network.continueRequest"sv).is_error());
    auto request_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(request_id, 200);
    harness.run_until_responses(record, 1);
    request_server.send_finished(request_id);
    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.settle();

    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "resolve network interception 1", "end of body of 1", "end of fetch 1" }));
    EXPECT(!is_rooted(controller->token()));
}

TEST_CASE(a_fetch_whose_request_webdriver_bidi_blocks_ends_once_aborted)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto reported = make_ref_counted<ReportedNetworkActivity>();
    WebDriverBiDiSession session { reported, { "network.beforeRequestSent"_string }, { "beforeRequestSent"sv } };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for("http://127.0.0.1:8000/blocked"sv);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    (void)run_until_intercepted(harness, reported, controller->token());
    EXPECT(is_rooted(controller->token()));

    // The fetch hands its network error over without sending its request.
    harness.with_execution_context([&] { controller->abort(*harness.settings); });
    harness.run_until_responses(record, 1);
    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.settle();

    EXPECT(record->responses[0]->is_aborted_network_error());
    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "abort 1", "end of fetch 1" }));
    EXPECT(request_server.messages().is_empty());
    EXPECT(!is_rooted(controller->token()));
}

TEST_CASE(a_webdriver_bidi_command_cannot_give_a_blocked_request_a_forbidden_method_or_a_url_that_is_not_http)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto reported = make_ref_counted<ReportedNetworkActivity>();
    WebDriverBiDiSession session { reported, { "network.beforeRequestSent"_string }, { "beforeRequestSent"sv } };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for("http://127.0.0.1:8000/forbidden-method"sv);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    auto intercepted = run_until_intercepted(harness, reported, controller->token());

    JsonObject forbidden_method;
    forbidden_method.set("method"sv, "CONNECT"sv);
    auto result = answer_interception(harness, intercepted[0], "network.continueRequest"sv, forbidden_method);
    VERIFY(result.is_error());
    EXPECT_EQ(result.error().error, "invalid argument"sv);

    JsonObject not_http_url;
    not_http_url.set("url"sv, "file:///"sv);
    result = answer_interception(harness, intercepted[0], "network.continueRequest"sv, not_http_url);
    VERIFY(result.is_error());
    EXPECT_EQ(result.error().error, "invalid argument"sv);

    // The request stays blocked, unsent, until the fetch is aborted.
    harness.with_execution_context([&] { controller->abort(*harness.settings); });
    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.settle();
    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "abort 1", "end of fetch 1" }));
    EXPECT(request_server.messages().is_empty());
}

TEST_CASE(a_request_no_intercept_matches_goes_on_without_an_answer)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto reported = make_ref_counted<ReportedNetworkActivity>();
    Web::WebDriver::Network::UrlPattern pattern;
    pattern.pathname = "/matched"_string;
    WebDriverBiDiSession session { reported, { "network.beforeRequestSent"_string }, { "beforeRequestSent"sv }, { move(pattern) } };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for("http://127.0.0.1:8000/unmatched"sv);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    (void)request_server.wait_for_request("GET"sv);
    EXPECT_EQ(reported->descriptions_of(controller->token()), (Vector<ByteString> { "beforeRequestSent GET 0" }));
    harness.with_execution_context([&] { controller->stop_fetch(); });
    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.settle();

    auto matched_request = harness.create_request_for("http://127.0.0.1:8000/matched"sv);
    auto matched_controller = GC::make_root(harness.fetch(matched_request, recording_responses(GC::Heap::the(), record)));
    auto intercepted = run_until_intercepted(harness, reported, matched_controller->token());
    EXPECT_EQ(intercepted[0].activity.request.url, matched_request->url());
    harness.with_execution_context([&] { matched_controller->stop_fetch(); });
    harness.run_until_step(commands, "end of fetch 2"sv);
    harness.settle();
}

TEST_CASE(a_second_answer_to_a_network_interception_changes_nothing)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto reported = make_ref_counted<ReportedNetworkActivity>();
    WebDriverBiDiSession session { reported, { "network.beforeRequestSent"_string }, { "beforeRequestSent"sv } };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for("http://127.0.0.1:8000/answered-twice"sv);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    auto intercepted = run_until_intercepted(harness, reported, controller->token());

    EXPECT(!answer_interception(harness, intercepted[0], "network.continueRequest"sv).is_error());
    (void)request_server.wait_for_request("GET"sv);
    EXPECT(!answer_interception(harness, intercepted[0], "network.failRequest"sv).is_error());

    // The request goes on as the first answer said, until the stop.
    harness.with_execution_context([&] { controller->stop_fetch(); });
    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.settle();
    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "resolve network interception 1", "resolve network interception 1", "stop 1", "end of fetch 1" }));
    EXPECT_EQ(request_server.messages(), (Vector<ByteString> { "start 0 GET /answered-twice", "stop 0" }));
}

TEST_CASE(the_fetches_of_a_request_are_intercepted_and_stopped_apart)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };
    auto& heap = GC::Heap::the();

    auto reported = make_ref_counted<ReportedNetworkActivity>();
    WebDriverBiDiSession session { reported, { "network.beforeRequestSent"_string, "network.fetchError"_string }, { "beforeRequestSent"sv } };

    auto request = harness.create_request_for("http://127.0.0.1:8000/fetched-twice-at-once"sv);
    auto blocked_record = make_ref_counted<AlgorithmCalls>();
    auto blocked_controller = GC::make_root(harness.fetch(request, recording_responses(heap, blocked_record)));
    auto blocked = run_until_intercepted(harness, reported, blocked_controller->token());

    // The request's second fetch reports under the request's id, with an interception of its own.
    auto stopped_record = make_ref_counted<AlgorithmCalls>();
    auto stopped_controller = GC::make_root(harness.fetch(request, recording_responses(heap, stopped_record)));
    auto stopped = run_until_intercepted(harness, reported, stopped_controller->token());
    EXPECT(blocked[0].request.has_value());
    EXPECT_EQ(stopped[0].request, blocked[0].request);

    // The second fetch goes on, and its stop names only that fetch.
    EXPECT(answer_interception(harness, stopped[0], "network.continueRequest"sv).value());
    (void)request_server.wait_for_request("GET"sv);
    harness.with_execution_context([&] { stopped_controller->stop_fetch(); });
    harness.run_until_step(commands, "end of fetch 2"sv);
    harness.settle();
    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "start fetch 2", "resolve network interception 2", "stop 2", "end of fetch 2" }));
    EXPECT_EQ(reported->descriptions_of(stopped_controller->token()), (Vector<ByteString> { "beforeRequestSent GET 0 intercepted", "stop 0: Fetch was stopped" }));
    EXPECT_EQ(reported->descriptions_of(blocked_controller->token()), (Vector<ByteString> { "beforeRequestSent GET 0 intercepted" }));
    EXPECT(blocked_record->responses.is_empty());

    // The first fetch is still blocked, and goes on once its interception is answered.
    EXPECT(!answer_interception(harness, blocked[0], "network.continueRequest"sv).is_error());
    auto request_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(request_id, 200);
    request_server.send_finished(request_id);
    harness.run_until_responses(blocked_record, 1);
    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.settle();
}

TEST_CASE(a_webdriver_bidi_answer_with_credentials_also_overrides_the_response)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto started = harness.record_started_fetches();
    StandInRequestServer request_server { harness };

    auto reported = make_ref_counted<ReportedNetworkActivity>();
    WebDriverBiDiSession session { reported, { "network.authRequired"_string }, { "authRequired"sv } };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for("http://127.0.0.1:8000/asks-for-credentials"sv);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    auto request_id = request_server.wait_for_request("GET"sv);
    VERIFY(started->fetch_params.size() == 1);

    // The fetch's request reaches the phase with a response that asks for credentials.
    auto response = Response::create();
    response->set_status(401);
    response->header_list()->append({ "WWW-Authenticate"sv, "Basic realm=\"test\""sv });
    auto continued = make_ref_counted<HandedOverResponses>();
    VERIFY(Web::Fetch::Fetching::can_wait_at_network_phase(started->fetch_params[0], Web::Fetch::Engine::NetworkPhase::AuthRequired));
    Web::Fetch::Fetching::wait_at_network_phase(started->fetch_params[0], Web::Fetch::Engine::NetworkPhase::AuthRequired, response, nullptr, [continued](auto const&, RefPtr<Response> continued_response) {
        continued->responses.append(continued_response.release_nonnull());
    });
    auto intercepted = run_until_intercepted(harness, reported, controller->token());

    // One command gives the credentials and replaces the response's headers.
    auto params = MUST(JsonValue::from_string(R"({"credentials":{"type":"password","username":"user","password":"pass"},"headers":[{"name":"X-Overridden","value":{"type":"string","value":"1"}}]})"sv)).as_object();
    EXPECT(!answer_interception(harness, intercepted[0], "network.continueResponse"sv, params).is_error());
    harness.run_tasks_until(GC::create_function(GC::Heap::the(), GC::captures(continued), [](auto& continued) { return !continued->responses.is_empty(); }));
    VERIFY(continued->responses.size() == 1);

    EXPECT_EQ(continued->responses[0]->header_list()->get("X-Overridden"sv).value_or({}), "1"sv);
    EXPECT_EQ(request->header_list()->get("Authorization"sv).value_or({}), "Basic dXNlcjpwYXNz"sv);

    request_server.send_headers(request_id, 200);
    request_server.send_finished(request_id);
    harness.run_until_responses(record, 1);
}

TEST_CASE(a_webdriver_bidi_answer_with_credentials_fetches_the_request_again_with_them)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto reported = make_ref_counted<ReportedNetworkActivity>();
    WebDriverBiDiSession session { reported, { "network.authRequired"_string }, { "authRequired"sv } };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for("http://127.0.0.1:8000/needs-credentials"sv);
    request->set_credentials_mode(Request::CredentialsMode::Include);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    auto first_request_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(first_request_id, 401, { { "WWW-Authenticate"sv, "Basic realm=\"test\""sv } });
    request_server.wait_for_authentication_entry_lookup();
    auto intercepted = run_until_intercepted(harness, reported, controller->token());

    auto params = MUST(JsonValue::from_string(R"({"credentials":{"type":"password","username":"user","password":"pass"},"headers":[{"name":"X-Overridden","value":{"type":"string","value":"1"}}]})"sv)).as_object();
    EXPECT(!answer_interception(harness, intercepted[0], "network.continueResponse"sv, params).is_error());

    // The request goes again with the credentials, and the fetch's response answers that, so the headers that replaced
    // those of the 401 go with the 401.
    auto second_request_id = request_server.wait_for_request("GET"sv);
    EXPECT_EQ(request_server.request_header(second_request_id, "Authorization"sv).value_or({}), "Basic dXNlcjpwYXNz"sv);
    request_server.send_headers(second_request_id, 200);
    request_server.send_finished(second_request_id);
    harness.run_until_responses(record, 1);
    auto response = record->responses[0]->record()->unsafe_response();
    EXPECT_EQ(response->status(), 200);
    EXPECT(!response->header_list()->contains("X-Overridden"sv));
    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.settle();
}

TEST_CASE(a_request_with_an_http_cache_keeps_no_memory_cache_while_the_memory_cache_is_disabled)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    StandInRequestServer request_server { harness };
    auto& heap = GC::Heap::the();
    auto memory_cache_was_enabled = Web::Fetch::Fetching::http_memory_cache_enabled();
    Web::Fetch::Fetching::set_http_memory_cache_enabled(false);
    ScopeGuard restore_memory_cache = [&] { Web::Fetch::Fetching::set_http_memory_cache_enabled(memory_cache_was_enabled); };
    Web::Fetch::Fetching::clear_http_memory_cache_entries();

    // The harness's document has an origin of the network, so its requests have an HTTP cache.
    auto origin = URL::Parser::basic_parse("http://127.0.0.1:8000/"sv)->origin();
    harness.document->set_origin(origin);
    harness.document->relevant_settings_object().set_top_level_origin(origin);

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for("http://127.0.0.1:8000/disabled-cache"sv);
    (void)harness.fetch(request, recording_responses(heap, record));
    auto request_id = request_server.wait_for_request("GET"sv);
    EXPECT(request_server.request_cache_mode(request_id) == HTTP::CacheMode::Default);
    request_server.send_headers(request_id, 200, { { "Cache-Control"sv, "max-age=3600"sv } });
    request_server.send_finished(request_id);
    harness.run_tasks_until(GC::create_function(heap, GC::captures(request), [](auto& request) { return request->done(); }));
    harness.settle();

    EXPECT_EQ(Web::Fetch::Fetching::http_memory_cache_partition_count_for_testing(), 0u);
}

TEST_CASE(a_request_s_http_cache_keeps_a_memory_cache_only_once_it_stores_a_response)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    StandInRequestServer request_server { harness };
    auto& heap = GC::Heap::the();
    auto memory_cache_was_enabled = Web::Fetch::Fetching::http_memory_cache_enabled();
    Web::Fetch::Fetching::set_http_memory_cache_enabled(true);
    ScopeGuard restore_memory_cache = [&] { Web::Fetch::Fetching::set_http_memory_cache_enabled(memory_cache_was_enabled); };
    Web::Fetch::Fetching::clear_http_memory_cache_entries();

    // The harness's document has an origin of the network, so its requests have an HTTP cache.
    auto origin = URL::Parser::basic_parse("http://127.0.0.1:8000/"sv)->origin();
    harness.document->set_origin(origin);
    harness.document->relevant_settings_object().set_top_level_origin(origin);

    auto fetch = [&](StringView url, StringView cache_control) {
        auto record = make_ref_counted<AlgorithmCalls>();
        auto request = harness.create_request_for(url);
        (void)harness.fetch(request, recording_responses(heap, record));
        auto request_id = request_server.wait_for_request("GET"sv);
        request_server.send_headers(request_id, 200, { { "Cache-Control"sv, cache_control } });
        request_server.send_finished(request_id);
        harness.run_tasks_until(GC::create_function(heap, GC::captures(request), [](auto& request) { return request->done(); }));
        harness.settle();
    };

    fetch("http://127.0.0.1:8000/not-stored"sv, "no-store"sv);
    EXPECT_EQ(Web::Fetch::Fetching::http_memory_cache_partition_count_for_testing(), 0u);

    fetch("http://127.0.0.1:8000/stored"sv, "max-age=3600"sv);
    EXPECT_EQ(Web::Fetch::Fetching::http_memory_cache_partition_count_for_testing(), 1u);
}

TEST_CASE(a_response_that_varies_on_authorization_is_only_stored_for_a_request_with_the_header)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    StandInRequestServer request_server { harness };
    auto& heap = GC::Heap::the();
    auto memory_cache_was_enabled = Web::Fetch::Fetching::http_memory_cache_enabled();
    Web::Fetch::Fetching::set_http_memory_cache_enabled(true);
    ScopeGuard restore_memory_cache = [&] {
        Web::Fetch::Fetching::clear_http_memory_cache_entries();
        Web::Fetch::Fetching::set_http_memory_cache_enabled(memory_cache_was_enabled);
    };
    Web::Fetch::Fetching::clear_http_memory_cache_entries();

    auto origin = URL::Parser::basic_parse("http://127.0.0.1:8000/"sv)->origin();
    harness.document->set_origin(origin);
    harness.document->relevant_settings_object().set_top_level_origin(origin);

    auto fetch = [&](StringView url, Optional<StringView> authorization) {
        auto record = make_ref_counted<AlgorithmCalls>();
        auto request = harness.create_request_for(url);
        if (authorization.has_value())
            request->header_list()->set({ "Authorization"sv, *authorization });
        (void)harness.fetch(request, recording_responses(heap, record));
        auto request_id = request_server.wait_for_request("GET"sv);
        request_server.send_headers(request_id, 200, { { "Cache-Control"sv, "max-age=3600"sv }, { "Vary"sv, "Authorization"sv } });
        request_server.send_finished(request_id);
        harness.run_tasks_until(GC::create_function(heap, GC::captures(request), [](auto& request) { return request->done(); }));
        harness.settle();
    };

    fetch("http://127.0.0.1:8000/varies"sv, {});
    EXPECT_EQ(Web::Fetch::Fetching::http_memory_cache_partition_count_for_testing(), 0u);

    fetch("http://127.0.0.1:8000/varies"sv, "Bearer token"sv);
    EXPECT_EQ(Web::Fetch::Fetching::http_memory_cache_partition_count_for_testing(), 1u);
}

TEST_CASE(a_response_that_varies_on_authorization_replaces_the_stored_response_of_a_request_without_the_header)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    StandInRequestServer request_server { harness };
    auto& heap = GC::Heap::the();
    auto memory_cache_was_enabled = Web::Fetch::Fetching::http_memory_cache_enabled();
    Web::Fetch::Fetching::set_http_memory_cache_enabled(true);
    ScopeGuard restore_memory_cache = [&] {
        Web::Fetch::Fetching::clear_http_memory_cache_entries();
        Web::Fetch::Fetching::set_http_memory_cache_enabled(memory_cache_was_enabled);
    };
    Web::Fetch::Fetching::clear_http_memory_cache_entries();

    auto origin = URL::Parser::basic_parse("http://127.0.0.1:8000/"sv)->origin();
    harness.document->set_origin(origin);
    harness.document->relevant_settings_object().set_top_level_origin(origin);

    // Fetches the URL, whose response has the headers if it is from the network. Returns whether it is a stored one.
    auto fetch = [&](HTTP::CacheMode cache_mode, Optional<Vector<HTTP::Header>> network_response_headers) {
        auto record = make_ref_counted<AlgorithmCalls>();
        auto request = harness.create_request_for("http://127.0.0.1:8000/replaced"sv);
        request->set_cache_mode(cache_mode);
        (void)harness.fetch(request, recording_responses(heap, record));
        if (network_response_headers.has_value()) {
            auto request_id = request_server.wait_for_request("GET"sv);
            request_server.send_headers(request_id, 200, network_response_headers.release_value());
            request_server.send_finished(request_id);
        }
        harness.run_until_responses(record, 1);
        harness.run_tasks_until(GC::create_function(heap, GC::captures(request), [](auto& request) { return request->done(); }));
        harness.settle();
        return record->responses[0]->record()->unsafe_response()->cache_state() == Response::CacheState::Local;
    };

    EXPECT(!fetch(HTTP::CacheMode::Default, Vector<HTTP::Header> { { "Cache-Control"sv, "max-age=3600"sv } }));
    EXPECT(fetch(HTTP::CacheMode::Default, {}));

    EXPECT(!fetch(HTTP::CacheMode::Reload, Vector<HTTP::Header> { { "Cache-Control"sv, "max-age=3600"sv }, { "Vary"sv, "Authorization"sv } }));
    EXPECT(!fetch(HTTP::CacheMode::Default, Vector<HTTP::Header> {}));
}

TEST_CASE(a_stored_response_keeps_the_body_bytes_that_arrived_before_its_headers)
{
    auto const body = "the whole body"sv;
    auto const path = ByteString::formatted("{}/TestFetchAlgorithms-{:016x}", Core::StandardPaths::tempfile_directory(), get_random<u64>());
    {
        auto file = MUST(Core::File::open(path, Core::File::OpenMode::Write | Core::File::OpenMode::MustBeNew));
        MUST(file->write_until_depleted(body.bytes()));
    }
    // A file that is still mapped cannot be removed on Windows, so this runs last, once the cache has unmapped it.
    ScopeGuard remove_file = [&path] { MUST(FileSystem::remove(path, FileSystem::RecursionMode::Disallowed)); };

    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    StandInRequestServer request_server { harness };
    auto& heap = GC::Heap::the();
    auto memory_cache_was_enabled = Web::Fetch::Fetching::http_memory_cache_enabled();
    Web::Fetch::Fetching::set_http_memory_cache_enabled(true);
    ScopeGuard restore_memory_cache = [&] {
        Web::Fetch::Fetching::clear_http_memory_cache_entries();
        Web::Fetch::Fetching::set_http_memory_cache_enabled(memory_cache_was_enabled);
    };
    Web::Fetch::Fetching::clear_http_memory_cache_entries();

    // The harness's document has an origin of the network, so its requests have an HTTP cache.
    auto origin = URL::Parser::basic_parse("http://127.0.0.1:8000/"sv)->origin();
    harness.document->set_origin(origin);
    harness.document->relevant_settings_object().set_top_level_origin(origin);

    auto url = "http://127.0.0.1:8000/body-before-headers"sv;
    {
        auto record = make_ref_counted<AlgorithmCalls>();
        auto request = harness.create_request_for(url);
        (void)harness.fetch(request, recording_responses(heap, record));
        auto request_id = request_server.wait_for_request("GET"sv);
        request_server.send_body_file(request_id, path, body.length());
        request_server.deliver_sent_messages();
        request_server.send_headers(request_id, 200, { { "Cache-Control"sv, "max-age=3600"sv } });
        request_server.send_finished(request_id);
        harness.run_tasks_until(GC::create_function(heap, GC::captures(request), [](auto& request) { return request->done(); }));
        harness.settle();
    }

    auto record = make_ref_counted<AlgorithmCalls>();
    FetchAlgorithms::Input input { Web::Fetch::Engine::BodyIntent::ConsumeForCallback };
    input.process_response_consume_body = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView>, FetchAlgorithms::BodyBytes body) {
        record->consumed_body = true;
        if (auto const* bytes = body.get_pointer<Core::ImmutableBytes>())
            record->consumed_bytes = MUST(ByteBuffer::copy(bytes->bytes()));
    });
    (void)harness.fetch(harness.create_request_for(url), move(input));
    harness.run_tasks_until(GC::create_function(heap, GC::captures(record), [](auto& record) { return record->consumed_body; }));
    harness.settle();

    EXPECT_EQ(request_server.messages(), (Vector<ByteString> { "start 0 GET /body-before-headers" }));
    VERIFY(record->consumed_bytes.has_value());
    EXPECT_EQ(*record->consumed_bytes, MUST(ByteBuffer::copy(body.bytes())));
}

TEST_CASE(a_header_webdriver_bidi_changes_before_a_request_is_sent_selects_the_stored_response)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    StandInRequestServer request_server { harness };
    auto& heap = GC::Heap::the();
    auto memory_cache_was_enabled = Web::Fetch::Fetching::http_memory_cache_enabled();
    Web::Fetch::Fetching::set_http_memory_cache_enabled(true);
    ScopeGuard restore_memory_cache = [&] { Web::Fetch::Fetching::set_http_memory_cache_enabled(memory_cache_was_enabled); };

    // The harness's document has an origin of the network, so its requests have an HTTP cache.
    auto origin = URL::Parser::basic_parse("http://127.0.0.1:8000/"sv)->origin();
    harness.document->set_origin(origin);
    harness.document->relevant_settings_object().set_top_level_origin(origin);

    auto url = "http://127.0.0.1:8000/varies-by-language"sv;
    auto fetch_in = [&](StringView language, NonnullRefPtr<AlgorithmCalls> const& record) {
        auto request = harness.create_request_for(url);
        request->header_list()->set({ "Accept-Language"sv, language });
        (void)harness.fetch(request, recording_responses(heap, record));
        return request;
    };

    // The cache holds a fresh response for each of two languages.
    for (auto language : { "en"sv, "fr"sv }) {
        auto record = make_ref_counted<AlgorithmCalls>();
        auto request = fetch_in(language, record);
        auto request_id = request_server.wait_for_request("GET"sv);
        request_server.send_headers(request_id, 200, { { "Cache-Control"sv, "max-age=3600"sv }, { "Vary"sv, "Accept-Language"sv }, { "Content-Language"sv, language } });
        request_server.send_finished(request_id);
        harness.run_tasks_until(GC::create_function(heap, GC::captures(request), [](auto& request) { return request->done(); }));
    }

    auto reported = make_ref_counted<ReportedNetworkActivity>();
    WebDriverBiDiSession session { reported, { "network.beforeRequestSent"_string }, { "beforeRequestSent"sv } };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for(url);
    request->header_list()->set({ "Accept-Language"sv, "en"sv });
    auto controller = GC::make_root(harness.fetch(request, recording_responses(heap, record)));
    auto intercepted = run_until_intercepted(harness, reported, controller->token());

    // The command changes the request's language before the cache is consulted.
    auto params = MUST(JsonValue::from_string(R"({"headers":[{"name":"Accept-Language","value":{"type":"string","value":"fr"}}]})"sv)).as_object();
    EXPECT(!answer_interception(harness, intercepted[0], "network.continueRequest"sv, params).is_error());
    harness.run_until_responses(record, 1);
    harness.settle();

    auto response = record->responses[0]->record()->unsafe_response();
    EXPECT(response->cache_state() == Response::CacheState::Local);
    EXPECT_EQ(response->header_list()->get("Content-Language"sv).value_or({}), "fr"sv);
    size_t started_requests = 0;
    for (auto const& message : request_server.messages()) {
        if (message.starts_with("start "sv))
            ++started_requests;
    }
    EXPECT_EQ(started_requests, 2u);
}

TEST_CASE(a_blocked_request_aborted_after_it_is_continued_looks_up_no_stored_response)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    StandInRequestServer request_server { harness };
    auto& heap = GC::Heap::the();
    auto memory_cache_was_enabled = Web::Fetch::Fetching::http_memory_cache_enabled();
    Web::Fetch::Fetching::set_http_memory_cache_enabled(true);
    ScopeGuard restore_memory_cache = [&] { Web::Fetch::Fetching::set_http_memory_cache_enabled(memory_cache_was_enabled); };

    // The harness's document has an origin of the network, so its requests have an HTTP cache.
    auto origin = URL::Parser::basic_parse("http://127.0.0.1:8000/"sv)->origin();
    harness.document->set_origin(origin);
    harness.document->relevant_settings_object().set_top_level_origin(origin);

    // The cache holds a response that is stale at once. A lookup drops it, unless the request takes a stale response.
    auto url = "http://127.0.0.1:8000/stale-at-once"sv;
    {
        auto record = make_ref_counted<AlgorithmCalls>();
        auto request = harness.create_request_for(url);
        (void)harness.fetch(request, recording_responses(heap, record));
        auto request_id = request_server.wait_for_request("GET"sv);
        request_server.send_headers(request_id, 200, { { "Cache-Control"sv, "max-age=0"sv } });
        request_server.send_finished(request_id);
        harness.run_tasks_until(GC::create_function(heap, GC::captures(request), [](auto& request) { return request->done(); }));
    }

    // The blocked request is continued, then aborted, before its fetch goes on.
    {
        auto reported = make_ref_counted<ReportedNetworkActivity>();
        WebDriverBiDiSession session { reported, { "network.beforeRequestSent"_string }, { "beforeRequestSent"sv } };

        auto record = make_ref_counted<AlgorithmCalls>();
        auto controller = GC::make_root(harness.fetch(harness.create_request_for(url), recording_responses(heap, record)));
        auto intercepted = run_until_intercepted(harness, reported, controller->token())[0];
        harness.with_execution_context([&] {
            Web::WebDriver::BiDi::resolve_network_interception(intercepted.controller, intercepted.interception().value(), Web::Fetch::Engine::ContinueFetch {});
            controller->abort(*harness.settings);
        });
        harness.run_until_responses(record, 1);
        VERIFY(record->responses.size() == 1);
        EXPECT(record->responses[0]->is_aborted_network_error());
    }

    // The stored response is still there, so a request that takes a stale response gets it without the network.
    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for(url);
    request->set_cache_mode(HTTP::CacheMode::ForceCache);
    (void)harness.fetch(request, recording_responses(heap, record));
    harness.run_until_responses(record, 1);
    VERIFY(record->responses.size() == 1);
    EXPECT(record->responses[0]->record()->unsafe_response()->cache_state() == Response::CacheState::Local);
    size_t started_requests = 0;
    for (auto const& message : request_server.messages()) {
        if (message.starts_with("start "sv))
            ++started_requests;
    }
    EXPECT_EQ(started_requests, 1u);
}

TEST_CASE(a_session_that_starts_while_a_request_is_in_flight_intercepts_only_its_later_phases)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for("http://127.0.0.1:8000/blocked-at-response-started"sv);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    auto request_id = request_server.wait_for_request("GET"sv);

    // A session that starts while the request is in flight intercepts its response only.
    auto reported = make_ref_counted<ReportedNetworkActivity>();
    WebDriverBiDiSession session { reported, { "network.beforeRequestSent"_string, "network.responseStarted"_string }, { "responseStarted"sv } };

    request_server.send_headers(request_id, 200);
    auto intercepted = run_until_intercepted(harness, reported, controller->token());
    EXPECT_EQ(reported->descriptions_of(controller->token()), (Vector<ByteString> { "responseStarted GET 0 intercepted" }));

    EXPECT(!answer_interception(harness, intercepted[0], "network.continueResponse"sv).is_error());
    harness.run_until_responses(record, 1);
    request_server.send_finished(request_id);
    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.settle();
}

TEST_CASE(a_cors_preflight_reports_its_network_activity_under_the_request_id_of_its_fetch)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto reported = make_ref_counted<ReportedNetworkActivity>();
    WebDriverBiDiSession session { reported, { "network.beforeRequestSent"_string, "network.responseCompleted"_string } };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for("http://127.0.0.1:8000/preflighted-with-events"sv);
    request->set_mode(Request::Mode::CORS);
    request->set_use_cors_preflight(true);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    auto preflight_id = request_server.wait_for_request("OPTIONS"sv);
    auto time_before_preflight_response = Web::HighResolutionTime::unsafe_shared_current_time();
    request_server.send_headers(preflight_id, 200, { { "Access-Control-Allow-Origin"sv, "*"sv } });
    auto request_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(request_id, 200, { { "Access-Control-Allow-Origin"sv, "*"sv } });
    request_server.send_finished(request_id);
    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.run_tasks_until(GC::create_function(GC::Heap::the(), GC::captures(request), [](auto& request) { return request->done(); }));

    EXPECT_EQ(reported->descriptions_of(controller->token()), (Vector<ByteString> { "beforeRequestSent OPTIONS 0 preflight", "responseStarted OPTIONS 0 preflight", "responseCompleted OPTIONS 0 preflight", "beforeRequestSent GET 0", "responseStarted GET 0", "responseStarted GET 0", "responseCompleted GET 0", "responseCompleted GET 0" }));
    auto ids = reported->request_ids_of(controller->token());
    VERIFY(!ids.is_empty() && ids[0].has_value());
    EXPECT(all_of(ids, [&](auto const& id) { return id == ids[0]; }));

    // The preflight has an end time of its own, from its completion on.
    for (auto const& activity : reported->activities) {
        if (activity.controller != controller->token())
            continue;
        auto is_completion = activity.activity.activity.has<Web::Fetch::Engine::Event::FetchNetworkActivity::ResponseCompleted>();
        auto is_preflight = activity.activity.cors_preflight_id.has_value();
        if (is_preflight && is_completion) {
            EXPECT(activity.end_time >= time_before_preflight_response);
            EXPECT(activity.end_time <= Web::HighResolutionTime::unsafe_shared_current_time());
        } else if (!is_completion) {
            EXPECT_EQ(activity.end_time, 0);
        }
    }
}

TEST_CASE(a_stopped_fetch_whose_cors_preflight_was_blocked_takes_no_late_answer)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };
    auto& heap = GC::Heap::the();

    auto reported = make_ref_counted<ReportedNetworkActivity>();
    WebDriverBiDiSession session { reported, { "network.beforeRequestSent"_string, "network.fetchError"_string }, { "beforeRequestSent"sv } };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for("http://127.0.0.1:8000/preflight-blocked"sv);
    request->set_mode(Request::Mode::CORS);
    request->set_use_cors_preflight(true);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(heap, record)));
    auto intercepted = run_until_intercepted(harness, reported, controller->token());
    EXPECT_EQ(reported->descriptions_of(controller->token()), (Vector<ByteString> { "beforeRequestSent OPTIONS 0 preflight intercepted" }));

    // The stop names the fetch, whose interceptions the Hub then releases.
    harness.with_execution_context([&] { controller->stop_fetch(); });
    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.settle();
    EXPECT_EQ(reported->descriptions_of(controller->token()), (Vector<ByteString> { "beforeRequestSent OPTIONS 0 preflight intercepted", "stop 0: Fetch was stopped", "failed OPTIONS 0 preflight: Intercepted fetch was stopped", "failed GET 0: CORS-preflight check failed" }));

    // The stopped fetch does not take a late answer for the preflight's interception, and sends no request.
    EXPECT(!answer_interception(harness, intercepted[0], "network.continueRequest"sv).value());
    harness.settle();
    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "stop 1", "end of fetch 1" }));
    EXPECT(request_server.messages().is_empty());
}

TEST_CASE(a_stop_of_a_fetch_whose_request_is_done_reports_nothing_to_webdriver_bidi)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request();
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    harness.run_tasks_until(GC::create_function(GC::Heap::the(), GC::captures(request), [](auto& request) { return request->done(); }));

    // A session that starts after the fetch hears nothing of the fetch's stop.
    auto reported = make_ref_counted<ReportedNetworkActivity>();
    WebDriverBiDiSession session { reported, { "network.beforeRequestSent"_string, "network.fetchError"_string } };
    harness.with_execution_context([&] {
        controller->abort(*harness.settings);
        controller->stop_fetch();
    });
    harness.settle();
    EXPECT(reported->descriptions_of(controller->token()).is_empty());
}

TEST_CASE(a_network_interception_is_offered_and_answered_on_a_thread_that_forbids_heap_access)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto& registry = Web::HTML::surrounding_agent().fetch_controller_registry;
    auto controller = GC::make_root(FetchController::create(registry));
    IGNORE_USE_IN_ESCAPING_LAMBDA auto token = controller->token();
    IGNORE_USE_IN_ESCAPING_LAMBDA Vector<ByteString> continued;

    auto thread = Threading::Thread::construct("FetchEngine"sv, [&]() -> intptr_t {
        GC::forbid_heap_access_on_this_thread();
        Web::Fetch::Engine::FetchEngineRecords records { make<Web::Fetch::Engine::FetchEngineRecords::Agent>() };
        auto observers = Web::Fetch::Engine::NetworkActivityObservers::create();
        observers->set_fetch_observation(true, Vector { Web::Fetch::Engine::NetworkPhase::BeforeRequestSent, Web::Fetch::Engine::NetworkPhase::ResponseStarted });
        auto offered = make_ref_counted<OfferedInterceptions>();
        auto record = records.start(Web::Fetch::Engine::FetchId { 1 }, make<InterceptionRecordingEventSink>(offered), observers).release_nonnull();

        auto request = Request::create();
        request->set_url(URL::Parser::basic_parse("https://example.com/"sv).release_value());
        auto fetch_params = FetchParams::create(token, Web::Fetch::Infrastructure::FetchControlBlock::create(), request, Web::Fetch::Infrastructure::FetchTimingInfo::create(), Web::current_loader_config());
        fetch_params->set_engine_record(record);

        VERIFY(Web::Fetch::Fetching::can_wait_at_network_phase(fetch_params, Web::Fetch::Engine::NetworkPhase::BeforeRequestSent));
        Web::Fetch::Fetching::wait_at_network_phase(fetch_params, Web::Fetch::Engine::NetworkPhase::BeforeRequestSent, nullptr, request, [&](auto const&, RefPtr<Response>) {
            continued.append(request->header_list()->get("X-Intercepted"sv).value_or({}));
        });
        VERIFY(offered->ids.size() == 1);
        Web::Fetch::Engine::ModifyRequest modified_request;
        modified_request.headers = Vector<HTTP::Header> { { "X-Intercepted"sv, "1"sv } };
        records.resolve_network_interception({ .fetch_id = Web::Fetch::Engine::FetchId { 1 }, .continuation_id = offered->ids[0], .decision = move(modified_request) });

        auto response = Response::create();
        response->set_status(200);
        VERIFY(Web::Fetch::Fetching::can_wait_at_network_phase(fetch_params, Web::Fetch::Engine::NetworkPhase::ResponseStarted));
        Web::Fetch::Fetching::wait_at_network_phase(fetch_params, Web::Fetch::Engine::NetworkPhase::ResponseStarted, response, nullptr, [&](auto const&, RefPtr<Response> continued_response) {
            continued.append(ByteString::number(continued_response->status()));
        });
        VERIFY(offered->ids.size() == 2);
        Web::Fetch::Engine::ModifyResponse modified_response;
        modified_response.status = 204;
        records.resolve_network_interception({ .fetch_id = Web::Fetch::Engine::FetchId { 1 }, .continuation_id = offered->ids[1], .decision = move(modified_response) });
        return 0;
    });
    thread->start();
    MUST(thread->join());

    EXPECT_EQ(continued, (Vector<ByteString> { "1", "204" }));
}

static Web::Bindings::ScriptResultForTesting run_script(FetchHarness const& harness, StringView source)
{
    auto result = Web::Bindings::evaluate_script_for_testing(*harness.settings, Utf16String::from_utf8_without_validation(source.bytes()));
    if (result.type == Web::Bindings::ScriptResultForTesting::Type::Throw)
        FAIL("the script threw");
    return result;
}

// A sync XHR runs no task while it waits for its response, so the tasks of a fetch that ends meanwhile wait too.
TEST_CASE(a_fetch_that_ends_while_a_sync_xhr_waits_ends_once_and_runs_its_algorithms_afterwards)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };
    auto& heap = GC::Heap::the();

    auto record = make_ref_counted<AlgorithmCalls>();
    auto input = recording_responses(heap, record);
    input.process_response_end_of_body = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView>) {
        record->calls.append("process response end of body"sv);
    });
    auto request = harness.create_request_for("http://127.0.0.1:8000/ends-during-sync-xhr"sv);
    auto token = harness.fetch(request, move(input))->token();
    auto request_id = request_server.wait_for_request("GET"sv);

    // Once the XHR's request has started, the fetch's response arrives whole. Once the fetch has ended, the heap
    // collects its garbage and the XHR's response arrives. Ten seconds after the XHR starts, each arrives regardless.
    struct {
        bool answered_fetch { false };
        bool answered_xhr { false };
        bool fetch_ended { false };
        bool rooted_at_end { true };
        size_t algorithm_calls_at_end { 0 };
        size_t ticks { 0 };
    } seen;
    auto timer = Core::Timer::create_repeating(AK::Duration::from_milliseconds(1), [&] {
        if (seen.answered_xhr)
            return;
        auto out_of_time = ++seen.ticks >= 10'000;
        if (!seen.answered_fetch) {
            if (!request_server.messages().contains_slow("start 1 GET /sync-xhr"sv) && !out_of_time)
                return;
            seen.answered_fetch = true;
            request_server.send_headers(request_id, 200);
            request_server.send_finished(request_id);
            return;
        }
        if (commands->steps.contains_slow("end of fetch 1"sv)) {
            seen.fetch_ended = true;
            seen.rooted_at_end = is_rooted(token);
            seen.algorithm_calls_at_end = record->responses.size() + record->calls.size();
            heap.collect_garbage_and_return_memory_to_system();
        } else if (!out_of_time) {
            return;
        }
        seen.answered_xhr = true;
        request_server.send_headers(1, 200, { { "Access-Control-Allow-Origin"sv, "*"sv } });
        request_server.send_finished(1);
    });
    timer->start();
    auto status = run_script(harness, "const xhr = new XMLHttpRequest(); xhr.open('GET', 'http://127.0.0.1:8000/sync-xhr', false); xhr.send(); xhr.status;"sv);
    timer->stop();

    // The fetch ended inside the XHR's nested event loop, before any of its algorithms ran.
    EXPECT(status.type == Web::Bindings::ScriptResultForTesting::Type::Number && status.number == 200);
    EXPECT(seen.fetch_ended);
    EXPECT(!seen.rooted_at_end);
    EXPECT_EQ(seen.algorithm_calls_at_end, 0u);

    // Its algorithms run once the event loop runs tasks again.
    harness.run_tasks_until(GC::create_function(heap, GC::captures(record), [](auto& record) { return !record->calls.is_empty(); }));
    harness.settle();
    EXPECT_EQ(record->responses.size(), 1u);
    EXPECT_EQ(record->calls, (Vector<StringView> { "process response end of body"sv }));
    size_t end_count = 0;
    for (auto const& step : commands->steps)
        end_count += step == "end of fetch 1"sv;
    EXPECT_EQ(end_count, 1u);
    EXPECT(!is_rooted(token));
}

// A sync XHR whose body is whole at its handover reads it at once, and the agent posts the stop of its request to the
// fetch engine, which stops the request and ends the fetch.
TEST_CASE(a_sync_xhr_whose_body_is_whole_at_its_handover_posts_the_stop_of_its_request)
{
    auto const body = "the whole body"sv;
    auto const path = ByteString::formatted("{}/TestFetchAlgorithms-{:016x}", Core::StandardPaths::tempfile_directory(), get_random<u64>());
    {
        auto file = MUST(Core::File::open(path, Core::File::OpenMode::Write | Core::File::OpenMode::MustBeNew));
        MUST(file->write_until_depleted(body.bytes()));
    }
    // A file that is still mapped cannot be removed on Windows, so this runs last, once the request has unmapped it.
    ScopeGuard remove_file = [&path] { MUST(FileSystem::remove(path, FileSystem::RecursionMode::Disallowed)); };

    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    // Once the XHR's request has started, its headers and its whole body arrive together, before its response is handed
    // over, and the request is left unfinished. Ten seconds after the XHR starts, they arrive regardless.
    struct {
        bool answered { false };
        size_t ticks { 0 };
    } seen;
    auto timer = Core::Timer::create_repeating(AK::Duration::from_milliseconds(1), [&] {
        if (seen.answered)
            return;
        if (!request_server.messages().contains_slow("start 0 GET /whole-body-sync-xhr"sv) && ++seen.ticks < 10'000)
            return;
        seen.answered = true;
        request_server.send_headers(0, 200, { { "Access-Control-Allow-Origin"sv, "*"sv } });
        request_server.send_body_file(0, path, body.length());
        request_server.deliver_sent_messages();
    });
    timer->start();
    auto result = run_script(harness, "const xhr = new XMLHttpRequest(); xhr.open('GET', 'http://127.0.0.1:8000/whole-body-sync-xhr', false); xhr.send(); `${xhr.status} ${xhr.responseText}`;"sv);
    timer->stop();
    request_server.wait_for_message("stop 0"sv);
    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.settle();

    EXPECT(result.type == Web::Bindings::ScriptResultForTesting::Type::String);
    EXPECT_EQ(result.string, "200 the whole body"_utf16);
    EXPECT_EQ(request_server.messages(), (Vector<ByteString> { "start 0 GET /whole-body-sync-xhr", "stop 0" }));
    // The transport posts its stop directly to its engine, which the stand-in RequestServer observed above.
    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "end of fetch 1" }));
}

namespace {

// A page client that records the network activity reported to it, and opens the files its page asks for.
class NetworkActivityPageClient final : public Web::PageClient {
    GC_CELL(NetworkActivityPageClient, Web::PageClient);
    GC_DECLARE_ALLOCATOR(NetworkActivityPageClient);

public:
    static GC::Ref<NetworkActivityPageClient> create(GC::Heap& heap, Web::PageId id)
    {
        auto client = heap.allocate<NetworkActivityPageClient>(id);
        client->m_page = Web::Page::create(client);
        return client;
    }

    virtual Web::PageId id() const override { return m_id; }
    virtual Web::Page& page() override { return *m_page; }
    virtual Web::Page const& page() const override { return *m_page; }
    virtual bool is_connection_open() const override { return true; }
    virtual Gfx::Palette palette() const override { VERIFY_NOT_REACHED(); }
    virtual Web::DevicePixelRect screen_rect() const override { return {}; }
    virtual double zoom_level() const override { return 1; }
    virtual double device_pixel_ratio() const override { return 1; }
    virtual double device_pixels_per_css_pixel() const override { return 1; }
    virtual Web::CSS::PreferredColorScheme preferred_color_scheme() const override { return Web::CSS::PreferredColorScheme::Auto; }
    virtual Web::CSS::PreferredContrast preferred_contrast() const override { return Web::CSS::PreferredContrast::Auto; }
    virtual Web::CSS::PreferredMotion preferred_motion() const override { return Web::CSS::PreferredMotion::NoPreference; }
    virtual size_t screen_count() const override { return 1; }
    virtual Queue<Web::QueuedInputEvent>& input_event_queue() override { VERIFY_NOT_REACHED(); }
    virtual void report_finished_handling_input_event(Web::PageId, u64, Web::EventResult) override { }
    virtual Web::HTML::CrossProcessId allocate_cross_process_id() override { return { 2, s_next_cross_process_id++ }; }
    virtual void request_frame() override { }
    virtual bool is_headless() const override { return true; }

    virtual void request_file(Web::FileRequest request) override
    {
        auto file = Core::File::open(request.path(), Core::File::OpenMode::Read);
        if (file.is_error()) {
            request.on_file_request_finish(file.release_error());
            return;
        }
        request.on_file_request_finish(file.value()->leak_handle());
    }

    virtual void page_did_start_network_request(u64 request_id, URL::URL const& url, ByteString const& method, Vector<HTTP::Header> const& request_headers, ReadonlyBytes request_body, Optional<String> initiator_type, String const& referrer_policy, bool is_navigation_request, Web::Fetch::Infrastructure::Request::Priority priority) override
    {
        VERIFY(request_headers.size() == 1);
        calls.append(ByteString::formatted("start {} {} {} {}: {} body {} initiator {} referrer policy {} navigation {} priority {}", request_id, method, url, request_headers[0].name, request_headers[0].value, StringView { request_body }, initiator_type.value_or("none"_string), referrer_policy, is_navigation_request, to_underlying(priority)));
    }

    virtual void page_did_receive_network_response_headers(u64 request_id, u32 status_code, Optional<String> reason_phrase, Vector<HTTP::Header> const& response_headers, Requests::CacheState cache_state) override
    {
        VERIFY(response_headers.size() == 1);
        calls.append(ByteString::formatted("headers {} {} {} {}: {} cache state {}", request_id, status_code, reason_phrase.value_or("none"_string), response_headers[0].name, response_headers[0].value, to_underlying(cache_state)));
    }

    virtual void page_did_receive_network_response_body(u64 request_id, ReadonlyBytes data) override
    {
        calls.append(ByteString::formatted("body {} {}", request_id, StringView { data }));
    }

    virtual void page_did_finish_network_request(u64 request_id, u64 body_size, Requests::RequestTimingInfo const& timing_info, Optional<Requests::NetworkError> const& network_error) override
    {
        auto error = network_error.has_value() ? Requests::network_error_to_string(*network_error) : "none"sv;
        calls.append(ByteString::formatted("finish {} {} encoded {} error {}", request_id, body_size, timing_info.encoded_body_size, error));
    }

    Vector<ByteString> calls;

private:
    explicit NetworkActivityPageClient(Web::PageId id)
        : m_id(id)
    {
    }

    virtual void visit_edges(Visitor& visitor) override
    {
        Base::visit_edges(visitor);
        visitor.visit(m_page);
    }

    GC::Ptr<Web::Page> m_page;
    Web::PageId m_id;
    static inline u64 s_next_cross_process_id { 1 };
};

GC_DEFINE_ALLOCATOR(NetworkActivityPageClient);

}

// The active document of a new top-level traversable of the page.
static GC::Ref<Web::DOM::Document> create_document_of_page(Web::Page& page)
{
    auto traversable = Web::HTML::LocalTraversableNavigable::create_a_new_top_level_traversable(page, nullptr, {});
    page.set_top_level_traversable(traversable);
    return *traversable->active_document();
}

// One of each network activity. Requests of several RequestServers can have the same request ID.
static Vector<TransportActivity> each_network_activity(u64 transport_id)
{
    Web::Fetch::Engine::RequestId const request_id { 1 };
    Vector<TransportActivity> activities;
    activities.append({
        .request_id = request_id,
        .transport_id = Web::Fetch::Engine::TransportId { transport_id },
        .activity = TransportActivity::RequestStarted {
            .url = URL::Parser::basic_parse("https://example.com/upload"sv).release_value(),
            .method = "POST",
            .headers = { { "Accept"sv, "*/*"sv } },
            .body = Core::ImmutableBytes::adopt(MUST(ByteBuffer::copy("hello"sv.bytes()))),
            .initiator_type = "fetch"_string,
            .referrer_policy = Web::ReferrerPolicy::ReferrerPolicy::NoReferrer,
            .is_navigation_request = false,
            .priority = Web::Fetch::Infrastructure::RequestPriority::High,
        },
    });
    activities.append({
        .request_id = request_id,
        .transport_id = Web::Fetch::Engine::TransportId { transport_id },
        .activity = TransportActivity::ResponseHeaders {
            .status_code = 200,
            .reason_phrase = "OK"_string,
            .headers = { { "Content-Type"sv, "text/plain"sv } },
            .cache_state = Requests::CacheState::Local,
        },
    });
    activities.append({
        .request_id = request_id,
        .transport_id = Web::Fetch::Engine::TransportId { transport_id },
        .activity = TransportActivity::ResponseBodyBytes { Core::ImmutableBytes::adopt(MUST(ByteBuffer::copy("world"sv.bytes()))) },
    });
    activities.append({
        .request_id = request_id,
        .transport_id = Web::Fetch::Engine::TransportId { transport_id },
        .activity = TransportActivity::RequestFinished {
            .total_size = 5,
            .timing_info = { .encoded_body_size = 5 },
            .network_error = Requests::NetworkError::IncompleteContent,
        },
    });
    return activities;
}

TEST_CASE(network_activity_is_reported_to_the_page_of_the_realm_that_started_the_fetch)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;

    auto& heap = GC::Heap::the();
    auto first_page_client = NetworkActivityPageClient::create(heap, Web::PageId { 1 });
    auto second_page_client = NetworkActivityPageClient::create(heap, Web::PageId { 2 });
    auto first_document = create_document_of_page(first_page_client->page());
    auto second_document = create_document_of_page(second_page_client->page());

    auto first_request = harness.create_request();
    auto first_controller = harness.fetch(first_request, FetchAlgorithms::Input { Web::Fetch::Engine::BodyIntent::DrainAndDiscard }, first_document);
    auto second_request = harness.create_request();
    auto second_controller = harness.fetch(second_request, FetchAlgorithms::Input { Web::Fetch::Engine::BodyIntent::DrainAndDiscard }, second_document);

    FetchEventSink first_event_sink { first_controller };
    for (auto& activity : each_network_activity(7))
        first_event_sink.handle_event(move(activity));
    FetchEventSink { second_controller }.handle_event(each_network_activity(8).take_first());

    EXPECT_EQ(first_page_client->calls, (Vector<ByteString> {
                                            "start 7 POST https://example.com/upload Accept: */* body hello initiator fetch referrer policy no-referrer navigation false priority 0",
                                            "headers 7 200 OK Content-Type: text/plain cache state 1",
                                            "body 7 world",
                                            "finish 7 5 encoded 5 error Connection was closed before entire response was received",
                                        }));
    EXPECT_EQ(second_page_client->calls, (Vector<ByteString> { "start 8 POST https://example.com/upload Accept: */* body hello initiator fetch referrer policy no-referrer navigation false priority 0" }));

    harness.run_tasks_until(GC::create_function(heap, GC::captures(first_request, second_request), [](auto& first_request, auto& second_request) {
        return first_request->done() && second_request->done();
    }));
}

TEST_CASE(loads_that_start_no_network_request_report_no_network_activity)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    ResourceLoaderWithoutRequestServer resource_loader { GC::Heap::the() };

    auto& heap = GC::Heap::the();
    auto page_client = NetworkActivityPageClient::create(heap, Web::PageId { 1 });
    auto document = create_document_of_page(page_client->page());
    document->set_url(URL::Parser::basic_parse("about:version"sv).release_value());

    // Each load reaches the loader and fails there: one finds no RequestServer, the other no resource.
    auto record = make_ref_counted<AlgorithmCalls>();
    for (auto url : { "http://127.0.0.1:8000/"sv, "resource://ladybird/no-such-resource"sv }) {
        FetchAlgorithms::Input input { Web::Fetch::Engine::BodyIntent::DrainAndDiscard };
        input.process_response = GC::create_function(heap, GC::captures(record), [](auto& record, GC::Ref<ResponseView> response) {
            auto const& message = response->network_error_message();
            record->calls.append(message.has_value() && message->starts_with_bytes("Load failed: "sv) ? "failed in the loader"sv : "other"sv);
        });
        auto request = harness.create_request_for(url);
        request->set_destination(Request::Destination::Image);
        (void)harness.fetch(request, move(input), document);
    }

    harness.run_tasks_until(GC::create_function(heap, GC::captures(record), [](auto& record) { return record->calls.size() == 2; }));
    EXPECT_EQ(record->calls, (Vector<StringView> { "failed in the loader"sv, "failed in the loader"sv }));
    EXPECT(page_client->calls.is_empty());
}

TEST_CASE(an_agent_has_a_devtools_client_while_any_page_of_it_has_one)
{
    auto observers = Web::Fetch::Engine::NetworkActivityObservers::create();
    EXPECT(!observers->has_devtools_client());

    observers->page_did_gain_devtools_client();
    observers->page_did_gain_devtools_client();
    observers->page_did_lose_devtools_client();
    EXPECT(observers->has_devtools_client());

    observers->page_did_lose_devtools_client();
    EXPECT(!observers->has_devtools_client());
}

TEST_CASE(a_fetch_reads_the_network_activity_observers_of_its_agent)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;

    auto& heap = GC::Heap::the();
    auto started = harness.record_fetches_started_on_the_agents_executor();
    auto request = harness.create_request();
    (void)harness.fetch(request, FetchAlgorithms::Input { Web::Fetch::Engine::BodyIntent::DrainAndDiscard });
    harness.run_tasks_until(GC::create_function(heap, GC::captures(request), [](auto& request) { return request->done(); }));
    VERIFY(started->fetch_params.size() == 1);
    auto fetch_params = started->fetch_params.take_first();

    auto& agent = Web::HTML::surrounding_agent();
    VERIFY(fetch_params->engine_record());
    EXPECT_EQ(&fetch_params->engine_record()->network_activity_observers(), agent.network_activity_observers.ptr());

    agent.network_activity_observers->page_did_gain_devtools_client();
    EXPECT(fetch_params->engine_record()->network_activity_observers().has_devtools_client());
    agent.network_activity_observers->page_did_lose_devtools_client();
    EXPECT(!fetch_params->engine_record()->network_activity_observers().has_devtools_client());
}

static void expect_network_phases_of(Web::Fetch::Infrastructure::FetchTimingInfo const& timing_info, Requests::RequestTimingInfo const& finished)
{
    auto expected = timing_info.final_network_phases(finished, Web::HTML::CanUseCrossOriginIsolatedAPIs::No);
    EXPECT(timing_info.final_connection_timing_info().has_value());
    if (!timing_info.final_connection_timing_info().has_value())
        return;
    EXPECT_EQ(timing_info.final_connection_timing_info()->domain_lookup_start_time, expected.final_connection_timing_info.domain_lookup_start_time);
    EXPECT_EQ(timing_info.final_connection_timing_info()->connection_end_time, expected.final_connection_timing_info.connection_end_time);
    EXPECT_EQ(timing_info.final_network_request_start_time(), expected.final_network_request_start_time);
    EXPECT_EQ(timing_info.final_network_response_start_time(), expected.final_network_response_start_time);
}

static Web::Fetch::Engine::FetchNetworkPhases network_phases(double request_start_time)
{
    Web::Fetch::Infrastructure::ConnectionTimingInfo connection_timing_info;
    connection_timing_info.connection_start_time = request_start_time - 1;
    return {
        .final_connection_timing_info = move(connection_timing_info),
        .final_network_request_start_time = request_start_time,
        .final_network_response_start_time = request_start_time + 1,
    };
}

TEST_CASE(a_load_that_finishes_before_its_response_is_handed_over_gives_the_agent_its_network_phases)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    StandInRequestServer request_server { harness };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = create_request_checked_for_integrity(harness, "http://127.0.0.1:8000/finished-before-handover"sv);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    auto request_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(request_id, 200, { { "Access-Control-Allow-Origin"sv, "*"sv } });
    request_server.send_finished(request_id, finished_timing_info(1000));
    harness.run_until_responses(record, 1);

    auto agent_timing_info = controller->control_block().agent_timing_info();
    VERIFY(agent_timing_info);
    expect_network_phases_of(*agent_timing_info, finished_timing_info(1000));
}

TEST_CASE(a_load_that_finishes_after_its_response_is_handed_over_gives_the_agent_its_network_phases)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    StandInRequestServer request_server { harness };

    auto delivered = deliver_a_body(harness, request_server, "http://127.0.0.1:8000/finished-after-handover"sv);
    auto agent_timing_info = delivered.controller->control_block().agent_timing_info();
    VERIFY(agent_timing_info);
    EXPECT(!agent_timing_info->final_connection_timing_info().has_value());

    request_server.send_finished(delivered.request_id, finished_timing_info(1000));
    run_until_encoded_size(harness, delivered.response, 1234);
    expect_network_phases_of(*agent_timing_info, finished_timing_info(1000));
    EXPECT_EQ(delivered.controller->control_block().agent_timing_info().ptr(), agent_timing_info.ptr());
}

TEST_CASE(network_phases_heard_before_a_handover_reach_each_timing_info_it_makes)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto controller = FetchController::create(Web::HTML::surrounding_agent().fetch_controller_registry);
    FetchEventSink event_sink { controller };
    auto& control_block = controller->control_block();

    event_sink.handle_event(RequestTransmissionEnded { network_phases(10) });
    EXPECT(!control_block.agent_timing_info());

    Web::Fetch::Engine::FetchTimingSeed seed;
    seed.post_redirect_start_time = 5;
    auto first = control_block.hand_over_timing(seed);
    EXPECT_EQ(first->post_redirect_start_time(), 5);
    EXPECT_EQ(first->final_network_request_start_time(), 10);

    // The next response of a manual redirect starts from the phases settled last. Phases settled later reach only the
    // newest handover's timing info.
    auto next = control_block.hand_over_timing(seed);
    EXPECT_NE(next.ptr(), first.ptr());
    EXPECT_EQ(next->final_network_request_start_time(), 10);
    event_sink.handle_event(RequestTransmissionEnded { network_phases(20) });
    EXPECT_EQ(next->final_network_request_start_time(), 20);
    EXPECT_EQ(first->final_network_request_start_time(), 10);
}

TEST_CASE(a_handover_gives_its_timing_info_each_field_of_the_seed_and_the_end_time_last_set_for_the_fetch)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto controller = FetchController::create(Web::HTML::surrounding_agent().fetch_controller_registry);
    auto& control_block = controller->control_block();

    auto timing_info = Web::Fetch::Infrastructure::FetchTimingInfo::create();
    timing_info->set_start_time(1);
    timing_info->set_redirect_start_time(2);
    timing_info->set_redirect_end_time(3);
    timing_info->set_post_redirect_start_time(4);
    timing_info->set_final_service_worker_start_time(5);
    timing_info->set_server_timing_headers({ "total;dur=6"_string });
    timing_info->set_render_blocking(true);
    control_block.set_end_time(7);

    auto handed_over = control_block.hand_over_timing(timing_info->seed());
    EXPECT_EQ(handed_over->start_time(), 1);
    EXPECT_EQ(handed_over->redirect_start_time(), 2);
    EXPECT_EQ(handed_over->redirect_end_time(), 3);
    EXPECT_EQ(handed_over->post_redirect_start_time(), 4);
    EXPECT_EQ(handed_over->final_service_worker_start_time(), 5);
    EXPECT_EQ(handed_over->server_timing_headers(), (Vector<String> { "total;dur=6"_string }));
    EXPECT(handed_over->render_blocking());
    EXPECT_EQ(handed_over->end_time(), 7);

    // An end time set later reaches it too.
    control_block.set_end_time(8);
    EXPECT_EQ(handed_over->end_time(), 8);
}

namespace {

// What the steps awaiting a body's end saw when they ran.
struct EndOfBodySteps : RefCounted<EndOfBodySteps> {
    GC_HOLDS_NO_CELL_EDGES;

    Vector<double> end_times;
    bool had_network_phases { false };
};

}

TEST_CASE(the_network_phases_of_a_load_reach_the_agent_before_the_end_of_its_body)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto controller = FetchController::create(Web::HTML::surrounding_agent().fetch_controller_registry);
    FetchEventSink event_sink { controller };
    auto agent_timing_info = controller->control_block().hand_over_timing({});

    auto steps = make_ref_counted<EndOfBodySteps>();
    controller->when_body_ends(Web::Fetch::Engine::DeliveryId(1), GC::create_function(GC::Heap::the(), GC::captures(steps, agent_timing_info), [](auto& steps, auto& agent_timing_info, double end_time) {
        steps->end_times.append(end_time);
        steps->had_network_phases = agent_timing_info->final_connection_timing_info().has_value();
    }));

    event_sink.handle_event(RequestTransmissionEnded { network_phases(10) });
    EXPECT(steps->end_times.is_empty());
    EXPECT_EQ(agent_timing_info->final_network_request_start_time(), 10);

    EndOfBody end_of_body {
        .delivery_id = Web::Fetch::Engine::DeliveryId(1),
        .end_time = 30,
    };
    event_sink.handle_event(move(end_of_body));
    EXPECT_EQ(steps->end_times, (Vector<double> { 30 }));
    EXPECT(steps->had_network_phases);
}

namespace {

// The completed responses a fetch reported, with the timings computed from each report.
struct CompletedResponses {
    Vector<u32> redirect_counts;
    Vector<double> request_starts;
    Vector<double> response_ends;
};

CompletedResponses completed_responses(ReportedNetworkActivity const& reported, Web::Fetch::Infrastructure::FetchControllerToken controller)
{
    CompletedResponses completed;
    for (auto const& activity : reported.activities) {
        if (activity.controller != controller || !activity.activity.activity.has<Web::Fetch::Engine::Event::FetchNetworkActivity::ResponseCompleted>() || activity.activity.cors_preflight_id.has_value())
            continue;
        auto const& request = activity.activity.request;
        auto timings = Web::WebDriver::BiDi::get_the_fetch_timings(request, Web::WebDriver::BiDi::timing_info_of(request), activity.end_time);
        completed.redirect_counts.append(request.redirect_count);
        completed.request_starts.append(timings.get_double_with_precision_loss("requestStart"sv).value());
        completed.response_ends.append(timings.get_double_with_precision_loss("responseEnd"sv).value());
    }
    return completed;
}

}

TEST_CASE(a_redirect_of_a_request_whose_redirect_mode_is_error_reports_a_failure_to_webdriver_bidi)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    StandInRequestServer request_server { harness };

    auto reported = make_ref_counted<ReportedNetworkActivity>();
    WebDriverBiDiSession session { reported, { "network.fetchError"_string } };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for("http://127.0.0.1:8000/redirects"sv);
    request->set_mode(Request::Mode::CORS);
    request->set_redirect_mode(Request::RedirectMode::Error);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    auto request_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(request_id, 302, { { "Location"sv, "/final"sv }, { "Access-Control-Allow-Origin"sv, "*"sv } });
    request_server.send_finished(request_id);
    harness.run_until_responses(record, 1);
    harness.settle();

    EXPECT(record->responses[0]->is_network_error());
    EXPECT_EQ(reported->descriptions_of(controller->token()), (Vector<ByteString> { "beforeRequestSent GET 0", "responseStarted GET 0", "failed GET 0: Request with 'error' redirect mode received redirect response" }));
}

TEST_CASE(a_redirected_fetch_reports_the_end_time_of_its_final_body_to_webdriver_bidi_and_resource_timing)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    StandInRequestServer request_server { harness };

    auto reported = make_ref_counted<ReportedNetworkActivity>();
    WebDriverBiDiSession session { reported, { "network.responseCompleted"_string } };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for("http://127.0.0.1:8000/redirect"sv);
    request->set_initiator_type(Request::InitiatorType::Fetch);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    auto& control_block = controller->control_block();

    // The redirect completes, and WebDriver BiDi sets the fetch's end time.
    auto redirect_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(redirect_id, 302, { { "Location"sv, "/final"sv } });
    request_server.send_finished(redirect_id, finished_timing_info(1000));
    auto final_id = request_server.wait_for_request("GET"sv);
    auto redirect_end_time = control_block.end_time();
    EXPECT_NE(redirect_end_time, 0);

    // The final body ends once the clock is past the redirect's end time by more than a coarsening interval.
    request_server.send_headers(final_id, 200);
    harness.run_until_responses(record, 1);
    auto clock_tick = Core::Timer::create_repeating(AK::Duration::from_milliseconds(1), [] { });
    clock_tick->start();
    harness.run_tasks_until(GC::create_function(GC::Heap::the(), GC::captures(redirect_end_time), [](auto& redirect_end_time) {
        return Web::HighResolutionTime::unsafe_shared_current_time() > redirect_end_time + 1;
    }));
    clock_tick->stop();
    request_server.send_finished(final_id, finished_timing_info(2000));
    auto response = record->responses[0]->record()->unsafe_response();
    run_until_encoded_size(harness, response, 1234);

    // The timing report and WebDriver BiDi share the fetch's end time, which is the final body's.
    auto agent_timing_info = control_block.agent_timing_info();
    VERIFY(agent_timing_info);
    EXPECT(agent_timing_info->end_time() > redirect_end_time + 1);
    EXPECT_EQ(control_block.end_time(), agent_timing_info->end_time());
    auto completed = completed_responses(*reported, controller->token());
    EXPECT_EQ(completed.redirect_counts, (Vector<u32> { 0, 1 }));
    VERIFY(completed.response_ends.size() == 2);
    auto time_origin = request->client_snapshot()->time_origin;
    for (auto const& reported_activity : reported->activities) {
        if (reported_activity.controller == controller->token())
            EXPECT_EQ(reported_activity.activity.request.time_origin_timestamp, time_origin - Web::HighResolutionTime::estimated_monotonic_time_of_the_unix_epoch());
    }
    EXPECT_EQ(completed.response_ends[0], Web::HighResolutionTime::coarsen_time(redirect_end_time) - time_origin);
    EXPECT_EQ(completed.response_ends[1], Web::HighResolutionTime::coarsen_time(agent_timing_info->end_time()) - time_origin);
    EXPECT_NE(completed.response_ends[1], completed.response_ends[0]);

    // The final body's completion reports the network phases of the final load.
    EXPECT_EQ(completed.request_starts[1], Web::HighResolutionTime::coarsen_time(agent_timing_info->final_network_request_start_time()) - time_origin);
}

TEST_CASE(a_cors_preflight_reports_none_of_its_network_phases_to_its_fetch)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    StandInRequestServer request_server { harness };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_request_for("http://127.0.0.1:8000/preflighted"sv);
    request->set_method("PUT");
    request->set_mode(Request::Mode::CORS);
    request->set_unsafe_request(true);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));

    // The preflight's request ends right after its headers.
    auto preflight_id = request_server.wait_for_request("OPTIONS"sv);
    request_server.send_headers(preflight_id, 200, { { "Access-Control-Allow-Origin"sv, "*"sv }, { "Access-Control-Allow-Methods"sv, "PUT"sv } });
    request_server.send_finished(preflight_id, finished_timing_info(9000));
    auto request_id = request_server.wait_for_request("PUT"sv);
    request_server.send_headers(request_id, 200, { { "Access-Control-Allow-Origin"sv, "*"sv } });
    harness.run_until_responses(record, 1);

    auto agent_timing_info = controller->control_block().agent_timing_info();
    VERIFY(agent_timing_info);
    EXPECT(!agent_timing_info->final_connection_timing_info().has_value());

    request_server.send_finished(request_id, finished_timing_info(1000));
    run_until_encoded_size(harness, record->responses[0]->record()->unsafe_response(), 1234);
    expect_network_phases_of(*agent_timing_info, finished_timing_info(1000));
}

TEST_CASE(a_file_navigation_keeps_the_network_phases_of_its_load)
{
    auto const path = ByteString::formatted("{}/TestFetchAlgorithms-{:016x}.html", Core::StandardPaths::tempfile_directory(), get_random<u64>());
    {
        auto file = MUST(Core::File::open(path, Core::File::OpenMode::Write | Core::File::OpenMode::MustBeNew));
        MUST(file->write_until_depleted("<p>file</p>"sv.bytes()));
    }
    ScopeGuard remove_file = [&path] { MUST(FileSystem::remove(path, FileSystem::RecursionMode::Disallowed)); };

    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    ResourceLoaderWithoutRequestServer resource_loader { GC::Heap::the() };
    auto page_client = NetworkActivityPageClient::create(GC::Heap::the(), Web::PageId { 1 });
    auto document = create_document_of_page(page_client->page());

    auto record = make_ref_counted<AlgorithmCalls>();
    auto url = URL::create_with_file_scheme(path);
    VERIFY(url.has_value());
    // A traversal back to a file: entry, which fetches it with the client of the document it replaces.
    auto request = harness.create_navigation_request_for(url->serialize());
    request->set_history_navigation(true);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record), document));
    harness.run_until_responses(record, 1);
    auto response = record->responses[0]->record()->unsafe_response();
    run_until_encoded_size(harness, response, 11);

    // A load without a RequestServer request has its network phases at its post-redirect start time.
    auto full_timing_info = controller->full_timing_info();
    VERIFY(full_timing_info);
    EXPECT_EQ(full_timing_info.ptr(), controller->control_block().agent_timing_info().ptr());
    expect_network_phases_of(*full_timing_info, {});
}

// A load without a RequestServer request runs its callbacks after a stop of its fetch, so main fetch still hands its
// response over, and the fetch ends there.
TEST_CASE(a_fetch_without_a_request_server_request_stopped_before_its_response_ends_at_its_handover)
{
    auto const path = ByteString::formatted("{}/TestFetchAlgorithms-{:016x}.html", Core::StandardPaths::tempfile_directory(), get_random<u64>());
    {
        auto file = MUST(Core::File::open(path, Core::File::OpenMode::Write | Core::File::OpenMode::MustBeNew));
        MUST(file->write_until_depleted("<p>file</p>"sv.bytes()));
    }
    ScopeGuard remove_file = [&path] { MUST(FileSystem::remove(path, FileSystem::RecursionMode::Disallowed)); };

    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    ResourceLoaderWithoutRequestServer resource_loader { GC::Heap::the() };
    auto page_client = NetworkActivityPageClient::create(GC::Heap::the(), Web::PageId { 1 });
    auto document = create_document_of_page(page_client->page());

    auto record = make_ref_counted<AlgorithmCalls>();
    auto url = URL::create_with_file_scheme(path);
    VERIFY(url.has_value());
    // A traversal back to a file: entry, as above.
    auto request = harness.create_navigation_request_for(url->serialize());
    request->set_history_navigation(true);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record), document));
    controller->stop_fetch();
    harness.run_until_step(commands, "end of fetch 1"sv);

    // The stop replaced the fetch's algorithms, so the handover runs none of them.
    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "stop 1", "end of fetch 1" }));
    EXPECT(controller->control_block().agent_timing_info());
    EXPECT(record->responses.is_empty());
    EXPECT(!is_rooted(controller->token()));
}

// The tasks of the document no longer run once its navigable is destroyed, so they stay queued until it is destroyed too.
static void hold_the_tasks_of(Web::DOM::Document& document)
{
    document.navigable()->set_has_been_destroyed();
}

TEST_CASE(a_fetch_stopped_while_main_fetch_reads_its_body_hands_its_failure_over)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = create_request_checked_for_integrity(harness, "http://127.0.0.1:8000/stopped-mid-read"sv);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    auto request_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(request_id, 200, { { "Access-Control-Allow-Origin"sv, "*"sv } });
    harness.run_tasks_until(GC::create_function(GC::Heap::the(), GC::captures(controller), [](auto& controller) { return controller->response_arrived(); }));

    harness.with_execution_context([&] { controller->stop_fetch(); });
    harness.run_until_step(commands, "end of fetch 1"sv);
    request_server.wait_for_message("stop 0"sv);
    harness.settle();

    // The stop replaced the fetch's algorithms, so the handover runs none of them.
    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "stop 1", "end of fetch 1" }));
    EXPECT_EQ(request_server.messages(), (Vector<ByteString> { "start 0 GET /stopped-mid-read", "stop 0" }));
    EXPECT(was_handed_over(*controller));
    EXPECT(record->responses.is_empty());
    EXPECT(!is_rooted(controller->token()));
}

// A body that is already in memory is read, and its response handed over, without a task of the document.
TEST_CASE(a_fetch_whose_document_holds_its_tasks_reads_a_body_in_memory_and_hands_it_over)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    auto document = create_test_document();

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = create_request_checked_for_integrity(harness, "data:,"sv);
    hold_the_tasks_of(*document);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record), document));
    harness.run_until_step(commands, "end of fetch 1"sv);
    EXPECT(was_handed_over(*controller));

    // The response's tasks go with the document.
    harness.with_execution_context([&] { document->destroy(); });
    harness.run_until_step(commands, "stop 1"sv);
    harness.settle();

    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "end of fetch 1", "stop 1" }));
    EXPECT(record->responses.is_empty());
    EXPECT(!is_rooted(controller->token()));
}

// The abort stops the request while main fetch reads the body to check its integrity, and main fetch hands a network
// error over.
TEST_CASE(a_fetch_aborted_while_main_fetch_reads_its_body_hands_over_a_network_error)
{
    auto const body = "the start of the body"sv;
    auto const path = ByteString::formatted("{}/TestFetchAlgorithms-{:016x}", Core::StandardPaths::tempfile_directory(), get_random<u64>());
    {
        auto file = MUST(Core::File::open(path, Core::File::OpenMode::Write | Core::File::OpenMode::MustBeNew));
        MUST(file->write_until_depleted(body.bytes()));
    }
    // A file that is still mapped cannot be removed on Windows, so this runs last, once the request has unmapped it.
    ScopeGuard remove_file = [&path] { MUST(FileSystem::remove(path, FileSystem::RecursionMode::Disallowed)); };

    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = create_request_checked_for_integrity(harness, "http://127.0.0.1:8000/aborted-mid-read"sv);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record)));
    auto request_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(request_id, 200, { { "Access-Control-Allow-Origin"sv, "*"sv } });
    request_server.send_body_file(request_id, path, body.length());
    harness.run_tasks_until(GC::create_function(GC::Heap::the(), GC::captures(controller), [](auto& controller) { return controller->response_arrived(); }));

    harness.with_execution_context([&] { controller->abort(*harness.settings); });
    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.run_until_responses(record, 1);
    request_server.wait_for_message("stop 0"sv);

    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "abort 1", "end of fetch 1" }));
    EXPECT_EQ(request_server.messages(), (Vector<ByteString> { "start 0 GET /aborted-mid-read", "stop 0" }));
    EXPECT(record->responses[0]->is_network_error());
    EXPECT(!is_rooted(controller->token()));
}

// A keepalive fetch outlives its document, and main fetch reads the whole of its body, past the channel's high watermark,
// and hands the response over.
TEST_CASE(a_keepalive_fetch_whose_document_is_destroyed_while_main_fetch_reads_its_body_reads_all_of_it)
{
    auto const body = ByteBuffer::create_zeroed(2 * MiB).release_value();
    auto const path = ByteString::formatted("{}/TestFetchAlgorithms-{:016x}", Core::StandardPaths::tempfile_directory(), get_random<u64>());
    {
        auto file = MUST(Core::File::open(path, Core::File::OpenMode::Write | Core::File::OpenMode::MustBeNew));
        MUST(file->write_until_depleted(body.bytes()));
    }
    // A file that is still mapped cannot be removed on Windows, so this runs last, once the request has unmapped it.
    ScopeGuard remove_file = [&path] { MUST(FileSystem::remove(path, FileSystem::RecursionMode::Disallowed)); };

    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };
    auto document = create_test_document();

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = create_request_checked_for_integrity(harness, "http://127.0.0.1:8000/keepalive-mid-read"sv);
    // The digest of the body.
    request->set_integrity_metadata("sha256-VkfwXsGJWJR9ModO63iPo5agXQurfBtx8RLOt+mzHu4="_utf16);
    request->set_keepalive(true);
    auto controller = GC::make_root(harness.fetch(request, recording_responses(GC::Heap::the(), record), document));
    auto request_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(request_id, 200, { { "Access-Control-Allow-Origin"sv, "*"sv } });
    request_server.send_body_file(request_id, path, body.size());
    harness.run_tasks_until(GC::create_function(GC::Heap::the(), GC::captures(controller), [](auto& controller) { return controller->response_arrived(); }));

    // The destruction leaves the keepalive fetch running.
    harness.with_execution_context([&] { document->destroy(); });
    request_server.send_finished(request_id, finished_timing_info(1000));
    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.settle();

    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "end of fetch 1" }));
    EXPECT_EQ(request_server.messages(), (Vector<ByteString> { "start 0 GET /keepalive-mid-read" }));
    VERIFY(harness.handed_over->responses.size() == 1);
    auto const& response = *harness.handed_over->responses[0];
    VERIFY(!response.is_network_error());
    EXPECT_EQ(response.body()->length(), body.size());
    EXPECT(!is_rooted(controller->token()));
}

// A request with a transfer lease runs the callbacks for what arrives with its finish, after its load has ended.
TEST_CASE(what_a_leased_request_delivers_after_its_load_has_ended_reaches_no_fetch)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_navigation_request_for("http://127.0.0.1:8000/leased"sv);
    request->set_method("POST");
    request->set_body(MUST(ByteBuffer::copy("hello"sv.bytes())));
    auto token = harness.fetch_as_a_navigation(request, recording_responses(GC::Heap::the(), record))->token();
    auto request_id = request_server.wait_for_request("POST"sv);
    request_server.send_headers(request_id, 200);
    harness.run_until_responses(record, 1);
    request_server.send_finished(request_id);
    request_server.send_headers(request_id, 200);
    request_server.send(MUST(Messages::RequestClient::RequestUploadProgress::static_encode(request_id, 5)));
    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.settle();

    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "end of body of 1", "end of fetch 1" }));
    EXPECT(!is_rooted(token));
}

TEST_CASE(algorithms_that_consume_a_body_need_a_consuming_intent)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;

    auto& heap = GC::Heap::the();
    auto algorithms_that_consume_a_body = [&heap](Web::Fetch::Engine::BodyIntent body_intent) {
        FetchAlgorithms::Input input { body_intent };
        input.process_response_consume_body = GC::create_function(heap, [](GC::Ref<ResponseView>, FetchAlgorithms::BodyBytes) { });
        return FetchAlgorithms::create(move(input));
    };

    EXPECT_DEATH("algorithms that consume a body have a consuming intent", (void)algorithms_that_consume_a_body(Web::Fetch::Engine::BodyIntent::DeliverStreamToConsumerAgent));
    EXPECT_DEATH("algorithms that consume a body have a consuming intent", (void)algorithms_that_consume_a_body(Web::Fetch::Engine::BodyIntent::DrainAndDiscard));
    EXPECT_EQ(algorithms_that_consume_a_body(Web::Fetch::Engine::BodyIntent::SyncAccumulate)->body_intent(), Web::Fetch::Engine::BodyIntent::SyncAccumulate);
}
