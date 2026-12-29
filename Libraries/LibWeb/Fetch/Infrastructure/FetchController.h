/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/HashMap.h>
#include <AK/WeakPtr.h>
#include <LibFetch/Fetch/Engine/FetchByteChannel.h>
#include <LibFetch/Fetch/Engine/FetchExecutor.h>
#include <LibFetch/Fetch/Infrastructure/FetchControlBlock.h>
#include <LibFetch/Fetch/Infrastructure/FetchTimingInfo.h>
#include <LibFetch/Fetch/Infrastructure/NetworkObservation.h>
#include <LibGC/Cell.h>
#include <LibGC/Function.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Export.h>
#include <LibWeb/Fetch/Infrastructure/FetchControllerRegistry.h>
#include <LibWeb/Fetch/Infrastructure/Task.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/EventLoop/Task.h>
#include <LibWeb/HTML/StructuredSerializeTypes.h>
#include <LibWebCommon/Fetch/Engine/Ids.h>
#include <LibWebCommon/Fetch/Engine/NetworkActivity.h>
#include <LibWebCommon/Fetch/Engine/NetworkInterception.h>

namespace Web::Fetch::Infrastructure {

// https://fetch.spec.whatwg.org/#fetch-controller
class WEB_API FetchController : public GC::Cell {
    GC_CELL(FetchController, GC::Cell);
    GC_DECLARE_ALLOCATOR(FetchController);

public:
    using State = FetchControlBlock::State;

    [[nodiscard]] static GC::Ref<FetchController> create(FetchControllerRegistry&);

    [[nodiscard]] FetchControllerToken token() const { return m_token; }
    [[nodiscard]] WeakPtr<FetchControllerRegistry> const& registry() const { return m_registry; }
    [[nodiscard]] FetchControlBlock& control_block() const { return *m_control_block; }

    // NB: The report timing steps are given the relevant settings object of the global object.
    void set_report_timing_steps(GC::Ref<GC::Function<void(HTML::EnvironmentSettingsObject&)>> report_timing_steps);

    [[nodiscard]] State state() const { return m_control_block->state(); }
    [[nodiscard]] RefPtr<FetchTimingInfo> full_timing_info() const { return m_control_block->full_timing_info(); }

    [[nodiscard]] bool has_report_timing_steps() const { return m_report_timing_steps != nullptr; }
    void report_timing(HTML::EnvironmentSettingsObject&) const;

    void resolve_network_interception(Engine::ContinuationId, Engine::NetworkDecision);

    // Once the network has delivered all of the delivery's body, runs the steps given its end time, unless the fetch has
    // ended. An abort, termination, stop or later call drops it.
    void when_body_ends(Engine::DeliveryId, GC::Ptr<GC::Function<void(HighResolutionTime::DOMHighResTimeStamp)>> steps);
    void did_end_body(Engine::Event::EndOfBody const&);
    void did_end_fetch();
    // Whether the fetch's engine is done with it, by when all of its body has arrived, so that there is nothing left to
    // stop. The body of a response that a service worker made can still arrive then, and an abort cancels it.
    [[nodiscard]] bool has_nothing_to_stop() const { return m_fetch_ended && !m_handle_fetch_cancel_steps; }
    // Forgets how to cancel the body, as script has read all of it. Returns whether the fetch's engine is done as well: it
    // can still be sending the body of the request.
    bool did_read_body_to_end()
    {
        m_handle_fetch_cancel_steps = nullptr;
        return m_fetch_ended;
    }
    // Lets go of the algorithms and of the body of the request, once the fetch's engine is done with it and its response
    // was processed. The body of the response keeps the controller alive for as long as script holds it.
    void let_go_of_request();
    // Sets the steps to run, once, when the fetch's engine is done with it, if there is nothing left to stop.
    void set_fetch_ended_steps(GC::Ref<GC::Function<void()>> steps) { m_fetch_ended_steps = steps; }
    // https://fetch.spec.whatwg.org/#fetch-controller-abort
    // NB: Aborts the controller without an error. The Rust bindings run the steps, given the realm to create the
    //     fallback error in.
    void abort(HTML::EnvironmentSettingsObject&);
    // Step 1 of aborting the controller, for the Rust bindings.
    bool set_state_to_aborted();
    Optional<HTML::IPCSerializationRecord> const& serialized_abort_reason() const { return m_serialized_abort_reason; }
    // A new, empty serialized abort reason, for the Rust bindings to set.
    HTML::IPCSerializationRecord& reset_serialized_abort_reason();
    void terminate();

    // Creates the controller's fetch params, whose fetch runs the algorithms. Called once.
    [[nodiscard]] NonnullRefPtr<FetchParams> create_fetch_params(NonnullRefPtr<Request>, GC::Ref<FetchAlgorithms const>, NonnullRefPtr<FetchTimingInfo>, NonnullRefPtr<LoaderConfigSnapshot const>);

    [[nodiscard]] GC::Ref<FetchAlgorithms const> algorithms() const;
    void set_algorithms(GC::Ref<FetchAlgorithms const> algorithms) { m_algorithms = algorithms; }

    // The request the controller's fetch params were created with.
    [[nodiscard]] NonnullRefPtr<Request> request() const;

    // The settings object of the principal realm of the realm that started the fetch.
    void set_settings_object(HTML::EnvironmentSettingsObject& settings_object) { m_settings_object = settings_object; }
    [[nodiscard]] HTML::EnvironmentSettingsObject& settings_object() const;

    // Creates a new ReadableStream for a body of the fetch's response, in the realm that script sees the response in.
    // That may be the realm of another world than the main one, which a settings object does not tell apart, so the
    // caller of fetch gives the steps; without them, it is the principal realm of the settings object.
    using CreateBodyStreamSteps = GC::Function<GC::Ref<Streams::ReadableStream>()>;
    void set_create_body_stream_steps(GC::Ptr<CreateBodyStreamSteps> steps) { m_create_body_stream_steps = steps; }
    [[nodiscard]] GC::Ref<Streams::ReadableStream> create_body_stream() const;

    // AD-HOC: Whether the preload whose response the fetch consumes reports its own timing to Resource Timing.
    [[nodiscard]] bool preload_reports_timing() const { return m_preload_reports_timing; }
    void set_preload_reports_timing(bool preload_reports_timing) { m_preload_reports_timing = preload_reports_timing; }

    // AD-HOC: Whether the fetch waits for the response of a preload whose entry it consumed. That response comes from
    //         the fetch of the preload, which this controller does not control.
    [[nodiscard]] bool waits_for_preloaded_response() const { return m_waits_for_preloaded_response; }
    void set_waits_for_preloaded_response(bool waits_for_preloaded_response) { m_waits_for_preloaded_response = waits_for_preloaded_response; }

    // The network observation of the request the controller's fetch params were created with.
    [[nodiscard]] RefPtr<NetworkObservation> const& network_observation() const { return m_network_observation; }

    // The fetch's own request as its latest network event reported it, or as it was when main fetch handed the fetch to
    // its engine.
    [[nodiscard]] Optional<Engine::Event::ObservedRequest> const& observed_request() const { return m_observed_request; }
    void set_observed_request(Engine::Event::ObservedRequest observed_request) { m_observed_request = move(observed_request); }

    [[nodiscard]] bool has_reported_network_activity() const { return m_has_reported_network_activity; }
    void set_has_reported_network_activity() { m_has_reported_network_activity = true; }

    [[nodiscard]] TaskDestination const& task_destination() const { return m_task_destination; }
    void set_task_destination(TaskDestination task_destination) { m_task_destination = move(task_destination); }

    // The page of the realm that started the fetch.
    [[nodiscard]] GC::Ref<Page> page() const;

    // Moves the fetch, before its response has arrived, to another task destination and body intent.
    void retarget(TaskDestination, Engine::BodyIntent);

    [[nodiscard]] bool is_keepalive() const { return m_is_keepalive; }
    void set_keepalive(bool is_keepalive) { m_is_keepalive = is_keepalive; }

    [[nodiscard]] bool response_arrived() const { return m_control_block->response_arrived(); }

    bool requires_network() const { return m_control_block->requires_network(); }
    bool has_started_request() const { return m_control_block->has_started_request(); }
    // The fetch this controller's fetch params started, and the executor its start was posted to. The controller's
    // stops and redirect answers are posted there, for that fetch.
    void set_started_fetch(Engine::FetchId, Engine::FetchExecutor&);
    [[nodiscard]] Optional<Engine::FetchId> started_fetch_id() const;
    [[nodiscard]] Engine::FetchExecutor& started_fetch_executor() const;

    void stop_fetch();
    void stop_request();
    void set_stop_steps(GC::Ref<GC::Function<void()>> stop_steps) { m_stop_steps = stop_steps; }

    // The entry of Bindings/Rust/src/html/shared_responses.rs that shares the response of the fetch, which has to know if
    // the fetch is stopped, aborted or terminated.
    void set_shared_response(GC::Ref<GC::Cell> shared_response) { m_shared_response = shared_response; }

    void set_handle_fetch_cancel_steps(GC::Ptr<GC::Function<void(Optional<HTML::IPCSerializationRecord> const&)>> steps) { m_handle_fetch_cancel_steps = steps; }

    void queue_fetch_task(GC::Ref<GC::Function<void()>>);

private:
    explicit FetchController(FetchControllerRegistry&);

    virtual void visit_edges(GC::Cell::Visitor&) override;
    virtual void finalize() override;

    WeakPtr<FetchControllerRegistry> m_registry;
    FetchControllerToken m_token;
    NonnullRefPtr<FetchControlBlock> m_control_block;
    RefPtr<Request> m_request;
    GC::Ptr<HTML::EnvironmentSettingsObject> m_settings_object;
    RefPtr<NetworkObservation> m_network_observation;
    Optional<Engine::Event::ObservedRequest> m_observed_request;
    bool m_has_reported_network_activity { false };

    // https://fetch.spec.whatwg.org/#fetch-controller-report-timing-steps
    // report timing steps (default null)
    //    Null or an algorithm accepting a global object.
    GC::Ptr<GC::Function<void(HTML::EnvironmentSettingsObject&)>> m_report_timing_steps;

    struct AwaitedEndOfBody {
        Engine::DeliveryId delivery_id;
        GC::Ptr<GC::Function<void(HighResolutionTime::DOMHighResTimeStamp)>> steps;
    };
    Optional<AwaitedEndOfBody> m_awaited_end_of_body;
    bool m_fetch_ended { false };
    GC::Ptr<GC::Function<void()>> m_fetch_ended_steps;

    // https://fetch.spec.whatwg.org/#fetch-controller-report-timing-steps
    // serialized abort reason (default null)
    //     Null or a Record (result of StructuredSerialize).
    Optional<HTML::IPCSerializationRecord> m_serialized_abort_reason;

    // AD-HOC: The fetch params' algorithms are kept on their controller, which every copy of the fetch params shares.
    // https://fetch.spec.whatwg.org/#fetch-params-process-request-body
    // process request body chunk length (default null)
    // https://fetch.spec.whatwg.org/#fetch-params-process-request-end-of-body
    // process request end-of-body (default null)
    // https://fetch.spec.whatwg.org/#fetch-params-process-early-hints-response
    // process early hints response (default null)
    // https://fetch.spec.whatwg.org/#fetch-params-process-response
    // process response (default null)
    // https://fetch.spec.whatwg.org/#fetch-params-process-response-end-of-body
    // process response end-of-body (default null)
    // https://fetch.spec.whatwg.org/#fetch-params-process-response-consume-body
    // process response consume body (default null)
    //     Null or an algorithm.
    GC::Ptr<FetchAlgorithms const> m_algorithms;

    // AD-HOC: The fetch params' task destination is kept on their controller, which every copy of the fetch params
    //         shares.
    // https://fetch.spec.whatwg.org/#fetch-params-task-destination
    // task destination (default null)
    //     Null, a global object, or a parallel queue.
    TaskDestination m_task_destination;
    GC::Ptr<CreateBodyStreamSteps> m_create_body_stream_steps;

    bool m_is_keepalive { false };
    bool m_preload_reports_timing { false };
    bool m_waits_for_preloaded_response { false };

    struct StartedFetch {
        Engine::FetchId fetch_id;
        NonnullRefPtr<Engine::FetchExecutor> fetch_executor;
    };
    Optional<StartedFetch> m_started_fetch;

    HashMap<u64, HTML::TaskID> m_ongoing_fetch_tasks;
    u64 m_next_fetch_task_id { 0 };

    // AD-HOC: Run when the fetch is stopped, for whatever was waiting on its response.
    GC::Ptr<GC::Function<void()>> m_stop_steps;
    GC::Ptr<GC::Cell> m_shared_response;
    GC::Ptr<GC::Function<void(Optional<HTML::IPCSerializationRecord> const&)>> m_handle_fetch_cancel_steps;
};

}
