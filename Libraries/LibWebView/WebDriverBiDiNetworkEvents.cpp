/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/NeverDestroyed.h>
#include <AK/Random.h>
#include <LibFetch/Fetch/Engine/NetworkConfiguration.h>
#include <LibFetch/WebDriver/BiDiNetwork.h>
#include <LibWebCommon/HighResolutionTime/Clocks.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/WebDriverBiDi.h>
#include <LibWebView/WebDriverBiDiNetworkEvents.h>

namespace WebView {

Web::Fetch::Engine::NetworkActivityObservers& ui_process_network_activity_observers()
{
    static NeverDestroyed<NonnullRefPtr<Web::Fetch::Engine::NetworkActivityObservers>> observers { Web::Fetch::Engine::NetworkActivityObservers::create() };
    return **observers;
}

void update_ui_process_network_activity_observers(Web::WebDriver::BiDiSessionState const& state)
{
    Web::WebDriver::BiDi::update_network_activity_observers(ui_process_network_activity_observers(), state);
}

}

namespace WebView {

bool WebDriverBiDi::network_events_enabled() const
{
    return m_session_state.is_active && any_of(m_enabled_events, [](auto const& name) { return name.starts_with_bytes("network."sv); });
}

static Optional<CanonicalNavigable&> navigable_with_id(Web::HTML::CrossProcessId navigable_id)
{
    auto* traversable = CanonicalTraversable::traversable_containing(navigable_id);
    if (!traversable)
        return {};
    return traversable->find(navigable_id);
}

RefPtr<BiDiNetworkRequest> WebDriverBiDi::network_request_of(BiDiObservedFetch& fetch, Optional<Web::Fetch::Engine::CorsPreflightId> cors_preflight_id) const
{
    if (cors_preflight_id.has_value())
        return fetch.bidi_cors_preflight_requests.get(*cors_preflight_id).value_or(nullptr);
    return fetch.bidi_request;
}

// The request's state, which the first event that reports the request creates, for a request with a navigable.
RefPtr<BiDiNetworkRequest> WebDriverBiDi::ensure_network_request(BiDiObservedFetch& fetch, Optional<Web::Fetch::Engine::CorsPreflightId> cors_preflight_id, Web::Fetch::Engine::Event::ObservedRequest const& request)
{
    if (auto state = network_request_of(fetch, cors_preflight_id))
        return state;
    if (!request.navigable_id.has_value() || !navigable_with_id(*request.navigable_id).has_value())
        return nullptr;

    auto state = make_ref_counted<BiDiNetworkRequest>();
    state->id = generate_random_uuid();
    state->navigable_id = *request.navigable_id;
    state->navigation = request.navigation_id;

    // NB: A CORS preflight's request has the WebDriver id of the request it is for.
    if (cors_preflight_id.has_value()) {
        auto fetch_state = ensure_network_request(fetch, {}, request);
        if (!fetch_state)
            return nullptr;
        state->id = fetch_state->id;
        fetch.bidi_cors_preflight_requests.set(*cors_preflight_id, *state);
    } else {
        fetch.bidi_request = state;
    }
    return state;
}

// https://w3c.github.io/webdriver-bidi/#get-the-network-intercepts
JsonArray WebDriverBiDi::get_network_intercepts(BiDiObservedFetch& fetch, Optional<Web::Fetch::Engine::CorsPreflightId> cors_preflight_id, Web::Fetch::Engine::Event::ObservedRequest const& request, StringView phase)
{
    if (m_session_state.network_intercepts.is_empty() || !is_event_enabled(MUST(String::formatted("network.{}", phase))))
        return {};
    if (auto state = network_request_of(fetch, cors_preflight_id); state && ((phase == "beforeRequestSent"sv && state->before_request_sent.contains(request.redirect_count)) || (phase == "responseStarted"sv && state->response_started.contains(request.redirect_count))))
        return {};
    auto state = ensure_network_request(fetch, cors_preflight_id, request);
    auto navigable = state ? navigable_with_id(state->navigable_id) : OptionalNone {};
    if (!navigable.has_value())
        return {};
    auto context = Web::Fetch::Engine::NetworkConfiguration::traversable_name(navigable->top_level_traversable().id());
    return Web::WebDriver::BiDi::get_the_network_intercepts(m_session_state, phase, context, request.url);
}

// https://w3c.github.io/webdriver-bidi/#process-a-network-event
JsonObject WebDriverBiDi::process_a_network_event(CanonicalNavigable const& navigable, BiDiNetworkRequest const& state, Web::Fetch::Engine::Event::ObservedRequest const& request, Web::Fetch::Infrastructure::FetchTimingInfo const& timing_info, double end_time, JsonArray const& intercepts) const
{
    JsonObject params;
    params.set("context"sv, navigable_id(navigable));
    params.set("userContext"sv, "default"sv);

    // 7. Let intercepts be the result of get the network intercepts with session, event, request, and top-level
    //    navigable id.
    // NB: The caller gives the intercepts that blocked the request at the event's phase, if any.

    // 10. If intercepts is not empty, let is blocked be true, otherwise let is blocked be false.
    auto is_blocked = !intercepts.is_empty();
    params.set("isBlocked"sv, is_blocked);
    if (is_blocked)
        params.set("intercepts"sv, intercepts);

    params.set("navigation"sv, state.navigation.has_value() ? JsonValue(*state.navigation) : JsonValue {});
    params.set("redirectCount"sv, request.redirect_count);
    JsonObject request_data;
    if (auto cached = state.request_data.get(request.redirect_count); cached.has_value())
        request_data = *cached;
    else
        request_data = Web::WebDriver::BiDi::get_the_request_data(state.id, request, timing_info, end_time);
    request_data.set("timings"sv, Web::WebDriver::BiDi::get_the_fetch_timings(request, timing_info, end_time));
    params.set("request"sv, move(request_data));
    params.set("timestamp"sv, UnixDateTime::now().milliseconds_since_epoch());
    return params;
}

// The end time the fetch's owner set last, which the events of a CORS preflight report as 0 until it completes.
static double end_time_of(BiDiObservedFetch const& fetch, Optional<Web::Fetch::Engine::CorsPreflightId> cors_preflight_id)
{
    return cors_preflight_id.has_value() ? 0 : fetch.owner().end_time();
}

// https://w3c.github.io/webdriver-bidi/#webdriver-bidi-before-request-sent
void WebDriverBiDi::network_before_request_sent(BiDiObservedFetch& fetch, Optional<Web::Fetch::Engine::CorsPreflightId> cors_preflight_id, Web::Fetch::Engine::Event::ObservedRequest const& request, Web::Fetch::Infrastructure::FetchTimingInfo const& timing_info, JsonArray const& intercepts)
{
    auto state = ensure_network_request(fetch, cors_preflight_id, request);
    if (!state || state->before_request_sent.contains(request.redirect_count))
        return;
    auto navigable = navigable_with_id(state->navigable_id);
    if (!navigable.has_value())
        return;

    // 4. Let redirect count be request's redirect count.
    // 5. Add redirect count to before request sent map[request].
    auto end_time = end_time_of(fetch, cors_preflight_id);
    state->before_request_sent.set(request.redirect_count);
    state->request_data.set(request.redirect_count, Web::WebDriver::BiDi::get_the_request_data(state->id, request, timing_info, end_time));
    if (is_event_enabled("network.beforeRequestSent"sv))
        emit_event_for_navigable("network.beforeRequestSent"sv, process_a_network_event(*navigable, *state, request, timing_info, end_time, intercepts), *navigable);
}

// https://w3c.github.io/webdriver-bidi/#event-network-responseStarted
void WebDriverBiDi::network_response_started(BiDiObservedFetch& fetch, Optional<Web::Fetch::Engine::CorsPreflightId> cors_preflight_id, Web::Fetch::Engine::Event::ObservedRequest const& request, Web::Fetch::Engine::Event::ObservedResponse const& response, Web::Fetch::Infrastructure::FetchTimingInfo const& timing_info, JsonArray const& intercepts)
{
    network_before_request_sent(fetch, cors_preflight_id, request, timing_info);
    auto state = network_request_of(fetch, cors_preflight_id);
    if (!state || state->response_started.contains(request.redirect_count))
        return;
    auto navigable = navigable_with_id(state->navigable_id);
    if (!navigable.has_value())
        return;
    state->response_started.set(request.redirect_count);

    // 5. Let sessions be the set of sessions for which an event is enabled given "network.responseStarted" and related
    //    navigables.
    if (is_event_enabled("network.responseStarted"sv)) {
        auto params = process_a_network_event(*navigable, *state, request, timing_info, end_time_of(fetch, cors_preflight_id), intercepts);
        params.set("response"sv, Web::WebDriver::BiDi::get_the_response_data(response, timing_info));
        emit_event_for_navigable("network.responseStarted"sv, move(params), *navigable);
    }
}

// https://w3c.github.io/webdriver-bidi/#event-network-authRequired
void WebDriverBiDi::network_auth_required(BiDiObservedFetch& fetch, Optional<Web::Fetch::Engine::CorsPreflightId> cors_preflight_id, Web::Fetch::Engine::Event::ObservedRequest const& request, Web::Fetch::Engine::Event::ObservedResponse const& response, Web::Fetch::Infrastructure::FetchTimingInfo const& timing_info, JsonArray const& intercepts)
{
    auto state = network_request_of(fetch, cors_preflight_id);
    if (!state || !is_event_enabled("network.authRequired"sv))
        return;
    auto navigable = navigable_with_id(state->navigable_id);
    if (!navigable.has_value())
        return;
    auto params = process_a_network_event(*navigable, *state, request, timing_info, end_time_of(fetch, cors_preflight_id), intercepts);
    params.set("response"sv, Web::WebDriver::BiDi::get_the_response_data(response, timing_info));
    emit_event_for_navigable("network.authRequired"sv, move(params), *navigable);
}

// https://w3c.github.io/webdriver-bidi/#event-network-responseCompleted
void WebDriverBiDi::network_response_completed(BiDiObservedFetch& fetch, Optional<Web::Fetch::Engine::CorsPreflightId> cors_preflight_id, Web::Fetch::Engine::Event::ObservedRequest const& request, Web::Fetch::Engine::Event::ObservedResponse const& response, Web::Fetch::Infrastructure::FetchTimingInfo const& timing_info)
{
    auto state = network_request_of(fetch, cors_preflight_id);
    if (!state || state->completed.contains(request.redirect_count) || state->transferred.contains(request.redirect_count))
        return;
    auto navigable = navigable_with_id(state->navigable_id);
    if (!navigable.has_value())
        return;
    state->completed.set(request.redirect_count);

    // NB: A response's completion sets the end time of a fetch that has none yet.
    double end_time = 0;
    if (cors_preflight_id.has_value()) {
        end_time = Web::HighResolutionTime::unsafe_shared_current_time();
    } else {
        if (!fetch.owner().end_time())
            fetch.owner().set_end_time(Web::HighResolutionTime::unsafe_shared_current_time());
        end_time = fetch.owner().end_time();
    }

    // 5. Let sessions be the set of sessions for which an event is enabled given "network.responseCompleted" and
    //    related navigables.
    if (!is_event_enabled("network.responseCompleted"sv))
        return;
    auto params = process_a_network_event(*navigable, *state, request, timing_info, end_time);
    params.set("response"sv, Web::WebDriver::BiDi::get_the_response_data(response, timing_info));
    emit_event_for_navigable("network.responseCompleted"sv, move(params), *navigable);
}

// https://w3c.github.io/webdriver-bidi/#event-network-fetchError
void WebDriverBiDi::network_fetch_error(BiDiObservedFetch& fetch, Optional<Web::Fetch::Engine::CorsPreflightId> cors_preflight_id, Web::Fetch::Engine::Event::ObservedRequest const& request, Web::Fetch::Infrastructure::FetchTimingInfo const& timing_info, StringView error_text)
{
    // 1. If before request sent map[request] does not contain request's redirect count, then run the WebDriver BiDi
    //    before request sent steps with request.
    network_before_request_sent(fetch, cors_preflight_id, request, timing_info);
    auto state = network_request_of(fetch, cors_preflight_id);
    bool is_first_terminal = state && !state->completed.contains(request.redirect_count) && !state->transferred.contains(request.redirect_count);
    if (is_first_terminal)
        state->completed.set(request.redirect_count);

    // NB: An error fails the fetch if the session blocks it.
    if (state) {
        if (auto blocked = m_blocked_network_requests.get(state->id); blocked.has_value() && blocked->held_fetch.has_value() && blocked->held_fetch->fetch.ptr() == &fetch && blocked->held_fetch->cors_preflight_id == cors_preflight_id) {
            auto interception = blocked->held_fetch->interception;
            m_blocked_network_requests.remove(state->id);
            fetch.owner().resolve_network_interception(interception, Web::Fetch::Engine::FailFetch {});
        }
    }
    if (!is_first_terminal)
        return;
    auto navigable = navigable_with_id(state->navigable_id);
    if (!navigable.has_value())
        return;

    // 4. For each session in the set of sessions for which an event is enabled given "network.fetchError" and related
    //    navigables:
    if (!is_event_enabled("network.fetchError"sv))
        return;

    // 1. Let params be the result of process a network event with session "network.fetchError", and request.
    auto params = process_a_network_event(*navigable, *state, request, timing_info, end_time_of(fetch, cors_preflight_id));

    // 2. Set the errorText field of params to an implementation-defined string describing the error which caused the
    //    request to be aborted.
    params.set("errorText"sv, String::from_utf8_with_replacement_character(error_text));

    emit_event_for_navigable("network.fetchError"sv, move(params), *navigable);
}

// Blocks the request at the phase if an intercept matches it, and answers the interception at once otherwise. Returns
// the intercepts that blocked the request.
JsonArray WebDriverBiDi::block_network_request_if_intercepted(BiDiObservedFetch& fetch, Optional<Web::Fetch::Engine::CorsPreflightId> cors_preflight_id, Web::Fetch::Engine::Event::ObservedRequest const& request, Web::Fetch::Engine::NetworkPhase phase, Web::Fetch::Engine::ContinuationId interception)
{
    auto intercepts = network_events_enabled() ? get_network_intercepts(fetch, cors_preflight_id, request, Web::WebDriver::BiDi::network_phase_name(phase)) : JsonArray {};
    auto state = network_request_of(fetch, cors_preflight_id);
    // NB: A request has one block at a time, so a fetch whose request another fetch holds blocked goes on.
    if (intercepts.is_empty() || !state || m_blocked_network_requests.contains(state->id)) {
        fetch.owner().resolve_network_interception(interception, Web::Fetch::Engine::ContinueFetch {});
        return {};
    }

    // NB: The session holds the continuation before it publishes the event, so a command can resume the request at once.
    m_blocked_network_requests.set(state->id, BlockedNetworkRequest {
                                                  .page = nullptr,
                                                  .navigable_id = state->navigable_id,
                                                  .generation = m_next_network_interception_generation++,
                                                  .url = request.url,
                                                  .navigation_id = state->navigation.map([](auto const& id) { return Utf16String::from_utf8(id); }),
                                                  .interception = {},
                                                  .held_fetch = BlockedNetworkRequest::HeldFetch { fetch.make_weak_ptr(), cors_preflight_id, interception, phase },
                                              });
    return intercepts;
}

void WebDriverBiDi::receive_network_activity(BiDiObservedFetch& fetch, Web::Fetch::Engine::Event::FetchNetworkActivity const& activity)
{
    auto cors_preflight_id = activity.cors_preflight_id;
    auto const& request = activity.request;
    auto timing_info = Web::WebDriver::BiDi::timing_info_of(request);
    auto enabled = network_events_enabled();
    activity.activity.visit(
        [&](Web::Fetch::Engine::Event::FetchNetworkActivity::BeforeRequestSent const& reached) {
            JsonArray intercepts;
            if (reached.interception.has_value())
                intercepts = block_network_request_if_intercepted(fetch, cors_preflight_id, request, Web::Fetch::Engine::NetworkPhase::BeforeRequestSent, *reached.interception);
            if (enabled)
                network_before_request_sent(fetch, cors_preflight_id, request, timing_info, intercepts);
        },
        [&](Web::Fetch::Engine::Event::FetchNetworkActivity::ResponseStarted const& reached) {
            JsonArray intercepts;
            if (reached.interception.has_value())
                intercepts = block_network_request_if_intercepted(fetch, cors_preflight_id, request, Web::Fetch::Engine::NetworkPhase::ResponseStarted, *reached.interception);
            if (enabled)
                network_response_started(fetch, cors_preflight_id, request, reached.response, timing_info, intercepts);
        },
        [&](Web::Fetch::Engine::Event::FetchNetworkActivity::AuthRequired const& reached) {
            JsonArray intercepts;
            if (reached.interception.has_value())
                intercepts = block_network_request_if_intercepted(fetch, cors_preflight_id, request, Web::Fetch::Engine::NetworkPhase::AuthRequired, *reached.interception);
            if (enabled)
                network_auth_required(fetch, cors_preflight_id, request, reached.response, timing_info, intercepts);
        },
        [&](Web::Fetch::Engine::Event::FetchNetworkActivity::RequestUpdated const&) {
            if (auto state = network_request_of(fetch, cors_preflight_id))
                state->request_data.set(request.redirect_count, Web::WebDriver::BiDi::get_the_request_data(state->id, request, timing_info, end_time_of(fetch, cors_preflight_id)));
        },
        [&](Web::Fetch::Engine::Event::FetchNetworkActivity::ResponseCompleted const& completed) {
            if (enabled)
                network_response_completed(fetch, cors_preflight_id, request, completed.response, timing_info);
        },
        [&](Web::Fetch::Engine::Event::FetchNetworkActivity::Failed const& failed) {
            if (enabled)
                network_fetch_error(fetch, cors_preflight_id, request, timing_info, failed.reason);
        });
}

void WebDriverBiDi::network_fetch_stopped(BiDiObservedFetch& fetch, Optional<Web::Fetch::Engine::Event::ObservedRequest> const& request, bool request_is_done, StringView error_text)
{
    // A stopped fetch releases its interceptions even if its request is already done.
    m_blocked_network_requests.remove_all_matching([&](auto const&, auto const& blocked) {
        return blocked.held_fetch.has_value() && blocked.held_fetch->fetch.ptr() == &fetch;
    });
    if (!network_events_enabled() || !request.has_value() || request_is_done)
        return;
    network_fetch_error(fetch, {}, *request, Web::WebDriver::BiDi::timing_info_of(*request), error_text);
}

Optional<JsonObject> WebDriverBiDi::network_response_for_navigation(BiDiObservedFetch& fetch, Web::Fetch::Engine::Event::ObservedRequest const& request, Web::Fetch::Engine::Event::ObservedResponse const& response, Web::Fetch::Infrastructure::FetchTimingInfo const& timing_info, Optional<double> time_origin)
{
    if (!network_events_enabled())
        return {};
    auto state = network_request_of(fetch, {});
    if (!state || state->completed.contains(request.redirect_count))
        return {};
    auto navigable = navigable_with_id(state->navigable_id);
    if (!navigable.has_value())
        return {};

    // NB: The process populating the document reports the response's completion once it has read the body.
    state->transferred.set(request.redirect_count);
    JsonObject result;
    result.set("parameters"sv, process_a_network_event(*navigable, *state, request, timing_info, timing_info.end_time()));
    result.set("response"sv, Web::WebDriver::BiDi::get_the_response_data(response, timing_info));
    result.set("postRedirectStartTime"sv, timing_info.post_redirect_start_time());
    result.set("timeOrigin"sv, time_origin.has_value() ? JsonValue(*time_origin) : JsonValue {});
    return result;
}

}
