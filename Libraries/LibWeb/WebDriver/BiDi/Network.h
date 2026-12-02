/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/JsonObject.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/Fetch/Engine/NetworkActivity.h>
#include <LibWebCommon/Fetch/Engine/NetworkInterception.h>
#include <LibWebCommon/Fetch/Infrastructure/FetchControllerToken.h>

namespace Web::WebDriver::BiDi {

// Where this process reports the network activity of its fetches while a session is active.
struct WEB_API NetworkActivitySink {
    AK_ALLOC_WITH_KMALLOC;

    // The request names the request state the fetch shares with other fetches of the same request, if any.
    Function<void(Fetch::Infrastructure::FetchControllerToken, Optional<u64> request, Fetch::Engine::Event::FetchNetworkActivity, double end_time)> on_activity;
    Function<void(Fetch::Infrastructure::FetchControllerToken, Optional<u64> request_id, Optional<Fetch::Engine::Event::ObservedRequest>, bool request_is_done, String error_text, double end_time)> on_stop;
    Function<void(Fetch::Infrastructure::FetchControllerToken)> on_forget;
    Function<void(u64 request)> on_forget_request;
};
WEB_API void set_network_activity_sink(NetworkActivitySink);

// NB: A session reaches only the window agent, so this is false on the thread of a worker.
WEB_API bool network_events_enabled();

void network_session_state_changed();

void receive_network_activity(Fetch::Infrastructure::FetchController&, Fetch::Engine::Event::FetchNetworkActivity);

void network_response_completed(Fetch::Infrastructure::FetchController&, Fetch::Engine::Event::ObservedResponse const&, Fetch::Infrastructure::FetchTimingInfo const&);

void network_fetch_stopped(Fetch::Infrastructure::FetchController&, StringView error_text);

void network_fetch_finalized(Fetch::Infrastructure::FetchController&);

// Returns whether the fetch, which may have stopped, took the decision.
WEB_API bool resolve_network_interception(Fetch::Infrastructure::FetchControllerToken, Fetch::Engine::ContinuationId, Fetch::Engine::NetworkDecision);

void network_navigation_response_finished(HTML::Navigable const&, JsonObject const&, Fetch::Infrastructure::Response const&, Fetch::Infrastructure::FetchTimingInfo const*, Optional<StringView> error = {});

}
