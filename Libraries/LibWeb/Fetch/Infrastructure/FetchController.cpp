/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Engine/EngineCommand.h>
#include <LibFetch/Fetch/Engine/EngineEvent.h>
#include <LibFetch/Fetch/Engine/FetchExecutor.h>
#include <LibFetch/Fetch/Infrastructure/FetchParams.h>
#include <LibGC/Heap.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/Task.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/Streams/ReadableStream.h>
#include <LibWeb/WebDriver/BiDi/Network.h>

namespace Web::Fetch::Infrastructure {

extern "C" {

// Called by Bindings/Rust/src/fetch/infrastructure/fetch_controller.rs.
FetchController* web_fetch_controller_create();
void web_fetch_controller_terminate(FetchController*);
void web_fetch_controller_stop(void* controller);
HTML::IPCSerializationRecord const* web_fetch_controller_serialized_abort_reason(FetchController*);
bool web_fetch_controller_set_state_to_aborted(FetchController*);
HTML::IPCSerializationRecord* web_fetch_controller_reset_serialized_abort_reason(FetchController*);
void web_fetch_controller_stop_request(FetchController*);
bool web_fetch_controller_has_report_timing_steps(FetchController*);
void web_fetch_controller_set_stop_steps(FetchController*, GC::Cell*, void (*steps)(GC::Cell*));
void web_fetch_controller_set_fetch_ended_steps(FetchController*, GC::Cell*, void (*steps)(GC::Cell*));
void web_fetch_controller_report_timing(FetchController*, HTML::EnvironmentSettingsObject& global_settings_object);
bool web_fetch_controller_response_arrived(FetchController const*);
bool web_fetch_controller_did_read_body_to_end(FetchController*);
void web_fetch_controller_let_go_of_request(FetchController*);
u8 web_fetch_controller_progress(FetchController const*);
void web_fetch_controller_retarget_for_sync_xhr(FetchController*);

// Defined in Bindings/Rust/src/fetch/infrastructure/fetch_controller.rs.
void web_rust_fetch_controller_abort(FetchController&, HTML::EnvironmentSettingsObject&);

// Defined in Bindings/Rust/src/fetch/fetching.rs.
Streams::ReadableStream* web_fetch_create_body_stream(GC::Cell& realm);

// Defined in Bindings/Rust/src/html/shared_responses.rs.
void web_html_shared_response_did_stop_fetch(GC::Cell& entry);
}

GC_DEFINE_ALLOCATOR(FetchController);

FetchController::FetchController(FetchControllerRegistry& registry)
    : m_registry(registry)
    , m_token(registry.add({}, *this))
    , m_control_block(FetchControlBlock::create())
{
}

GC::Ref<FetchController> FetchController::create(FetchControllerRegistry& registry)
{
    return GC::Heap::the().allocate<FetchController>(registry);
}

void FetchController::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_settings_object);
    visitor.visit(m_report_timing_steps);
    if (m_awaited_end_of_body.has_value())
        visitor.visit(m_awaited_end_of_body->steps);
    visitor.visit(m_fetch_ended_steps);
    visitor.visit(m_algorithms);
    visitor.visit(m_task_destination);
    visitor.visit(m_body_stream_realm);
    visitor.visit(m_stop_steps);
    visitor.visit(m_shared_response);
    visitor.visit(m_handle_fetch_cancel_steps);
}

void FetchController::finalize()
{
    // A discarded response can leave an ongoing controller without a stop or end-of-body task.
    end_rendering_pending_operation(this);
    WebDriver::BiDi::network_fetch_finalized(*this);
    Base::finalize();
    if (m_registry)
        m_registry->remove({}, m_token);
}

NonnullRefPtr<FetchParams> FetchController::create_fetch_params(NonnullRefPtr<Request> request, GC::Ref<FetchAlgorithms const> algorithms, NonnullRefPtr<FetchTimingInfo> timing_info, NonnullRefPtr<LoaderConfigSnapshot const> loader_config)
{
    VERIFY(!m_algorithms);
    VERIFY(!m_request);
    VERIFY(!m_network_observation);

    auto fetch_params = FetchParams::create(m_token, m_control_block, request, move(timing_info), move(loader_config));
    m_algorithms = algorithms;
    m_control_block->set_body_intent(algorithms->body_intent());
    m_network_observation = request->ensure_network_observation();
    m_request = move(request);
    return fetch_params;
}

void FetchController::retarget(TaskDestination task_destination, Engine::BodyIntent body_intent)
{
    m_task_destination = move(task_destination);
    m_control_block->set_body_intent(body_intent);
}

NonnullRefPtr<Request> FetchController::request() const
{
    VERIFY(m_request);
    return *m_request;
}

GC::Ref<FetchAlgorithms const> FetchController::algorithms() const
{
    VERIFY(m_algorithms);
    return *m_algorithms;
}

GC::Ref<Page> FetchController::page() const
{
    return settings_object().page();
}

GC::Ref<Streams::ReadableStream> FetchController::create_body_stream() const
{
    if (m_body_stream_realm)
        return GC::Ref { *web_fetch_create_body_stream(*m_body_stream_realm) };
    return Streams::ReadableStream::create(settings_object());
}

void FetchController::set_report_timing_steps(GC::Ref<GC::Function<void(HTML::EnvironmentSettingsObject&)>> report_timing_steps)
{
    m_report_timing_steps = report_timing_steps;
}

// https://fetch.spec.whatwg.org/#finalize-and-report-timing
HTML::EnvironmentSettingsObject& FetchController::settings_object() const
{
    VERIFY(m_settings_object);
    return *m_settings_object;
}

void FetchController::report_timing(HTML::EnvironmentSettingsObject& global_settings_object) const
{
    // 1. Assert: this’s report timing steps is not null.
    VERIFY(m_report_timing_steps);

    // 2. Call this’s report timing steps with global.
    m_report_timing_steps->function()(global_settings_object);
}

void FetchController::resolve_network_interception(Engine::ContinuationId continuation_id, Engine::NetworkDecision decision)
{
    VERIFY(m_started_fetch.has_value());
    Engine::Command::ResolveNetworkInterception resolve {
        .fetch_id = m_started_fetch->fetch_id,
        .continuation_id = continuation_id,
        .decision = move(decision),
    };
    m_started_fetch->fetch_executor->post(move(resolve));
}

void FetchController::when_body_ends(Engine::DeliveryId delivery_id, GC::Ptr<GC::Function<void(HighResolutionTime::DOMHighResTimeStamp)>> steps)
{
    if (m_fetch_ended)
        return;
    m_awaited_end_of_body = AwaitedEndOfBody { delivery_id, steps };
}

void FetchController::did_end_body(Engine::Event::EndOfBody const& end_of_body)
{
    if (!m_awaited_end_of_body.has_value() || m_awaited_end_of_body->delivery_id != end_of_body.delivery_id)
        return;
    auto awaited = m_awaited_end_of_body.release_value();
    if (awaited.steps)
        awaited.steps->function()(end_of_body.end_time);
}

void FetchController::did_end_fetch()
{
    m_fetch_ended = true;
    m_awaited_end_of_body.clear();

    VERIFY(m_started_fetch.has_value());
    if (auto* registry = m_registry.ptr())
        registry->release_fetch(m_started_fetch->fetch_id);

    auto steps = exchange(m_fetch_ended_steps, nullptr);
    if (steps && has_nothing_to_stop())
        steps->function()();
}

void FetchController::let_go_of_request()
{
    VERIFY(has_nothing_to_stop());
    m_algorithms = FetchAlgorithms::create(FetchAlgorithms::Input { m_control_block->body_intent() });
    m_body_stream_realm = nullptr;

    // NB: The body of a keepalive request, which is small, counts against the quota of its client until the request is
    //     done.
    if (!m_request->keepalive())
        m_request->set_body({});
}

// https://fetch.spec.whatwg.org/#fetch-controller-abort
void FetchController::abort(HTML::EnvironmentSettingsObject& settings_object)
{
    web_rust_fetch_controller_abort(*this, settings_object);
}

// https://fetch.spec.whatwg.org/#fetch-controller-abort
bool FetchController::set_state_to_aborted()
{
    // NB: A stopped fetch has already discarded its response algorithms.
    if (m_control_block->is_stopped())
        return false;

    // 1. Set controller’s state to "aborted".
    m_control_block->set_state(State::Aborted);
    WebDriver::BiDi::network_fetch_stopped(*this, "Fetch was aborted"sv);
    return true;
}

HTML::IPCSerializationRecord& FetchController::reset_serialized_abort_reason()
{
    m_serialized_abort_reason.emplace();
    return m_serialized_abort_reason.value();
}

// https://fetch.spec.whatwg.org/#fetch-controller-terminate
void FetchController::terminate()
{
    // NB: A stopped fetch has given up the algorithms that the response of a terminated one is handed to.
    if (m_control_block->is_stopped())
        return;

    // To terminate a fetch controller controller, set controller’s state to "terminated".
    m_control_block->set_state(State::Terminated);
    WebDriver::BiDi::network_fetch_stopped(*this, "Fetch was terminated"sv);

    stop_request();
}

void FetchController::set_started_fetch(Engine::FetchId fetch_id, Engine::FetchExecutor& fetch_executor)
{
    VERIFY(!m_started_fetch.has_value());
    m_started_fetch = StartedFetch { fetch_id, fetch_executor };
}

Optional<Engine::FetchId> FetchController::started_fetch_id() const
{
    if (!m_started_fetch.has_value())
        return {};
    return m_started_fetch->fetch_id;
}

Engine::FetchExecutor& FetchController::started_fetch_executor() const
{
    VERIFY(m_started_fetch.has_value());
    return *m_started_fetch->fetch_executor;
}

void FetchController::stop_fetch()
{
    if (m_control_block->is_canceled())
        return;

    m_control_block->set_state(State::Stopped);
    WebDriver::BiDi::network_fetch_stopped(*this, "Fetch was stopped"sv);

    // AD-HOC: Some HTML elements need to stop an ongoing fetching process without causing any network error to be raised
    //         (which abort() and terminate() will both do). This is tricky because the fetch process runs across several
    //         nested Platform::EventLoopPlugin::deferred_invoke() invocations. For now, we "stop" the fetch process by
    //         cancelling any queued fetch tasks and then ignoring any callbacks.
    auto ongoing_fetch_tasks = move(m_ongoing_fetch_tasks);

    HTML::current_event_loop().task_queue().remove_tasks_matching([&](auto const& task) {
        return ongoing_fetch_tasks.remove_all_matching([&](u64, HTML::TaskID task_id) {
            return task.id() == task_id;
        });
    });

    if (m_algorithms)
        m_algorithms = FetchAlgorithms::create(FetchAlgorithms::Input { m_control_block->body_intent() });

    stop_request();

    if (auto stop_steps = m_stop_steps) {
        m_stop_steps = nullptr;
        stop_steps->function()();
    }
}

static Engine::EngineCommand stop_command(FetchControlBlock::State state, Engine::FetchId fetch_id)
{
    switch (state) {
    case FetchControlBlock::State::Aborted:
        return Engine::Command::Abort { fetch_id };
    case FetchControlBlock::State::Terminated:
        return Engine::Command::Terminate { fetch_id };
    case FetchControlBlock::State::Stopped:
        return Engine::Command::Stop { fetch_id };
    case FetchControlBlock::State::Ongoing:
        break;
    }
    VERIFY_NOT_REACHED();
}

// Posts the command that stops the network request of a fetch that is no longer ongoing, to the executor the fetch was
// started on.
void FetchController::stop_request()
{
    end_rendering_pending_operation(this);
    VERIFY(!m_control_block->is_ongoing());
    m_awaited_end_of_body.clear();

    if (auto cancel_steps = exchange(m_handle_fetch_cancel_steps, nullptr))
        cancel_steps->function()(m_serialized_abort_reason);

    if (auto shared_response = exchange(m_shared_response, nullptr))
        web_html_shared_response_did_stop_fetch(*shared_response);

    if (!m_started_fetch.has_value())
        return;
    m_started_fetch->fetch_executor->post(stop_command(state(), m_started_fetch->fetch_id));
}

// https://fetch.spec.whatwg.org/#queue-a-fetch-task
// AD-HOC: This allows tracking the queued task within the fetch controller so that we may cancel queued tasks when the
//         spec indicates that we must stop an ongoing fetch.
void FetchController::queue_fetch_task(GC::Ref<GC::Function<void()>> algorithm)
{
    auto fetch_task_id = m_next_fetch_task_id++;

    auto html_task_id = Infrastructure::queue_fetch_task(m_task_destination, GC::create_function<void()>(GC::Heap::the(), GC::captures(GC::Ref { *this }, fetch_task_id, algorithm), [](auto& fetch_controller, auto fetch_task_id, auto& algorithm) {
        fetch_controller->m_ongoing_fetch_tasks.remove(fetch_task_id);
        algorithm->function()();
    }));

    m_ongoing_fetch_tasks.set(fetch_task_id, html_task_id);
}

FetchController* web_fetch_controller_create()
{
    // NB: The controller is created on the thread of the realm of the caller, whose agent is the surrounding agent.
    return FetchController::create(HTML::surrounding_agent().fetch_controller_registry).ptr();
}

void web_fetch_controller_set_stop_steps(FetchController* controller, GC::Cell* cell, void (*steps)(GC::Cell*))
{
    controller->set_stop_steps(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *cell }, steps), [](auto& cell, auto& steps) {
        steps(cell.ptr());
    }));
}

void web_fetch_controller_set_fetch_ended_steps(FetchController* controller, GC::Cell* cell, void (*steps)(GC::Cell*))
{
    controller->set_fetch_ended_steps(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *cell }, steps), [](auto& cell, auto& steps) {
        steps(cell.ptr());
    }));
}

void web_fetch_controller_terminate(FetchController* controller)
{
    controller->terminate();
}

void web_fetch_controller_stop(void* controller)
{
    static_cast<FetchController*>(controller)->stop_fetch();
}

bool web_fetch_controller_set_state_to_aborted(FetchController* controller)
{
    return controller->set_state_to_aborted();
}

HTML::IPCSerializationRecord* web_fetch_controller_reset_serialized_abort_reason(FetchController* controller)
{
    return &controller->reset_serialized_abort_reason();
}

void web_fetch_controller_stop_request(FetchController* controller)
{
    controller->stop_request();
}

HTML::IPCSerializationRecord const* web_fetch_controller_serialized_abort_reason(FetchController* controller)
{
    auto const& serialized_abort_reason = controller->serialized_abort_reason();
    return serialized_abort_reason.has_value() ? &serialized_abort_reason.value() : nullptr;
}

bool web_fetch_controller_has_report_timing_steps(FetchController* controller)
{
    return controller->has_report_timing_steps();
}

void web_fetch_controller_report_timing(FetchController* controller, HTML::EnvironmentSettingsObject& global_settings_object)
{
    controller->report_timing(global_settings_object);
}

bool web_fetch_controller_did_read_body_to_end(FetchController* controller)
{
    return controller->did_read_body_to_end();
}

void web_fetch_controller_let_go_of_request(FetchController* controller)
{
    controller->let_go_of_request();
}

bool web_fetch_controller_response_arrived(FetchController const* controller)
{
    return controller->response_arrived();
}

// FetchProgress of Bindings/Rust/src/fetch/infrastructure/fetch_controller.rs.
u8 web_fetch_controller_progress(FetchController const* controller)
{
    return (controller->control_block().is_ongoing() ? 1 << 0 : 0)
        | (controller->has_started_request() ? 1 << 1 : 0)
        | (controller->requires_network() ? 1 << 2 : 0)
        | (controller->waits_for_preloaded_response() ? 1 << 3 : 0);
}

void web_fetch_controller_retarget_for_sync_xhr(FetchController* controller)
{
    controller->retarget(HTML::ParallelQueue::create(), Engine::BodyIntent::SyncAccumulate);
}

}
