/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <AK/Time.h>
#include <LibFetch/Fetch/Engine/NetworkConfiguration.h>
#include <LibFetch/Fetch/Fetching/NetworkObserverHooks.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibFetch/WebDriver/BiDiNetwork.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/FetchControllerRegistry.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/WebDriver/BiDi/BiDi.h>
#include <LibWeb/WebDriver/BiDi/Network.h>

namespace Web::WebDriver::BiDi {

static thread_local bool g_network_events_enabled { false };

static NetworkActivitySink& network_activity_sink()
{
    static NeverDestroyed<NetworkActivitySink> sink;
    return *sink;
}

void set_network_activity_sink(NetworkActivitySink sink)
{
    network_activity_sink() = move(sink);
}

bool network_events_enabled()
{
    return g_network_events_enabled;
}

void network_session_state_changed()
{
    auto const& state = session_state();
    g_network_events_enabled = network_events_enabled(state);
    update_network_activity_observers(*HTML::surrounding_agent().network_activity_observers, state);
}

// The id under which this process reports the activity of a request's fetches.
class ReportedRequest final : public Fetch::Infrastructure::NetworkObserverState {
    AK_ALLOC_WITH_KMALLOC;

public:
    static NonnullRefPtr<ReportedRequest> create(u64 id) { return adopt_ref(*new ReportedRequest(id)); }

    virtual ~ReportedRequest() override
    {
        if (auto const& sink = network_activity_sink(); sink.on_forget_request)
            sink.on_forget_request(m_id);
    }

    u64 id() const { return m_id; }

private:
    explicit ReportedRequest(u64 id)
        : m_id(id)
    {
    }

    u64 m_id { 0 };
};

static Optional<u64> reported_request_id(Fetch::Infrastructure::FetchController& controller)
{
    auto const& observation = controller.network_observation();
    if (!observation)
        return {};
    if (auto const& state = observation->observer_state())
        return static_cast<ReportedRequest const&>(*state).id();

    static thread_local u64 s_next_id { 1 };
    auto state = ReportedRequest::create(s_next_id++);
    observation->set_observer_state(state);
    return state->id();
}

static Optional<Fetch::Engine::ContinuationId> take_interception(Fetch::Engine::Event::FetchNetworkActivity& activity)
{
    return activity.activity.visit(
        [](OneOf<Fetch::Engine::Event::FetchNetworkActivity::BeforeRequestSent, Fetch::Engine::Event::FetchNetworkActivity::ResponseStarted, Fetch::Engine::Event::FetchNetworkActivity::AuthRequired> auto& phase) {
            return exchange(phase.interception, {});
        },
        [](auto&) -> Optional<Fetch::Engine::ContinuationId> { return {}; });
}

// Whether the session's intercepts may block the request at the phase the activity reports.
static bool may_be_intercepted(Fetch::Engine::Event::FetchNetworkActivity const& activity)
{
    auto phase = activity.phase();
    if (!phase.has_value())
        return false;
    auto navigable = HTML::local_navigable_with_id(*activity.request.navigable_id);
    if (!navigable)
        return true;
    auto context = Fetch::Engine::NetworkConfiguration::traversable_name(navigable->top_level_traversable()->id());
    return !get_the_network_intercepts(session_state(), network_phase_name(*phase), context, activity.request.url).is_empty();
}

void receive_network_activity(Fetch::Infrastructure::FetchController& controller, Fetch::Engine::Event::FetchNetworkActivity activity)
{
    auto const& sink = network_activity_sink();
    auto reports = g_network_events_enabled && sink.on_activity && activity.request.navigable_id.has_value();

    // NB: Only a session intercepts requests, and only those of an ongoing fetch with a navigable.
    if (!reports || !controller.control_block().is_ongoing() || !may_be_intercepted(activity)) {
        if (auto interception = take_interception(activity); interception.has_value())
            controller.resolve_network_interception(*interception, Fetch::Engine::ContinueFetch {});
    }
    if (!reports)
        return;

    auto end_time = end_time_of(controller.control_block(), activity);
    controller.set_has_reported_network_activity();
    auto request_id = reported_request_id(controller);
    sink.on_activity(controller.token(), request_id, move(activity), end_time);
}

static Fetch::Engine::Event::ObservedRequest observed_request_with_timings(Fetch::Engine::Event::ObservedRequest request, Fetch::Infrastructure::FetchTimingInfo const& timing_info)
{
    request.timing_seed = timing_info.seed();
    request.network_phases = timing_info.network_phases();
    return request;
}

void network_response_completed(Fetch::Infrastructure::FetchController& controller, Fetch::Engine::Event::ObservedResponse const& response, Fetch::Infrastructure::FetchTimingInfo const& timing_info)
{
    auto const& request = controller.observed_request();
    if (!request.has_value())
        return;
    receive_network_activity(controller, {
                                             .cors_preflight_id = {},
                                             .request = observed_request_with_timings(*request, timing_info),
                                             .activity = Fetch::Engine::Event::FetchNetworkActivity::ResponseCompleted { response },
                                         });
}

void network_fetch_stopped(Fetch::Infrastructure::FetchController& controller, StringView error_text)
{
    auto const& observed = controller.observed_request();
    auto request_is_done = !observed.has_value() || controller.request()->done();
    // NB: A stop is reported for a fetch whose activity was reported, and, while network events are enabled, for one
    //     whose request is not done.
    if (!controller.has_reported_network_activity() && !(g_network_events_enabled && !request_is_done))
        return;
    auto const& sink = network_activity_sink();
    if (!sink.on_stop)
        return;

    Optional<Fetch::Engine::Event::ObservedRequest> request;
    if (observed.has_value())
        request = observed_request_with_timings(*observed, *controller.control_block().timing_info_with(observed->timing_seed));
    controller.set_has_reported_network_activity();
    auto request_id = reported_request_id(controller);
    sink.on_stop(controller.token(), request_id, move(request), request_is_done, String::from_utf8_with_replacement_character(error_text), controller.control_block().end_time());
}

void network_fetch_finalized(Fetch::Infrastructure::FetchController& controller)
{
    if (!controller.has_reported_network_activity())
        return;
    if (auto const& sink = network_activity_sink(); sink.on_forget)
        sink.on_forget(controller.token());
}

bool resolve_network_interception(Fetch::Infrastructure::FetchControllerToken token, Fetch::Engine::ContinuationId continuation, Fetch::Engine::NetworkDecision decision)
{
    auto& registry = HTML::surrounding_agent().fetch_controller_registry;
    if (token.registry_id() != registry.id())
        return false;
    auto controller = registry.find(token);
    if (!controller || !controller->control_block().is_ongoing())
        return false;
    controller->resolve_network_interception(continuation, move(decision));
    return true;
}

void network_navigation_response_finished(HTML::Navigable const& navigable, JsonObject const& metadata, Fetch::Infrastructure::Response const& response, Fetch::Infrastructure::FetchTimingInfo const* timing_info, Optional<StringView> error)
{
    auto name = error.has_value() ? "network.fetchError"sv : "network.responseCompleted"sv;
    if (!g_network_events_enabled || !is_event_enabled(name))
        return;
    auto parameters = metadata.get_object("parameters"sv);
    if (!parameters.has_value())
        return;
    auto params = *parameters;
    params.set("timestamp"sv, UnixDateTime::now().milliseconds_since_epoch());
    if (error.has_value()) {
        params.set("errorText"sv, String::from_utf8_with_replacement_character(*error));
    } else {
        auto fallback_timings = Fetch::Infrastructure::FetchTimingInfo::create();
        auto const& timings = timing_info ? *timing_info : *fallback_timings;
        if (auto request = params.get_object("request"sv); request.has_value()) {
            auto old_timings = request->get_object("timings"sv);
            auto epoch_origin = old_timings->get("timeOrigin"sv)->get_double_with_precision_loss().value();
            auto origin = metadata.get("timeOrigin"sv);
            request->set("timings"sv, get_the_fetch_timings(timings, timings.end_time(), origin->is_null() ? Optional<double> {} : origin->get_double_with_precision_loss(), epoch_origin));
        }
        params.set("response"sv, get_the_response_data(Fetch::Fetching::observed_response(response), timings));
    }
    emit_event(navigable, MUST(String::from_utf8(name)), move(params));
}

}
