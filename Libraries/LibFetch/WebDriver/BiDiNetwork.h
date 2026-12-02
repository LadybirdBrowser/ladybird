/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Engine/NetworkActivityObservers.h>
#include <LibFetch/Fetch/Infrastructure/FetchControlBlock.h>
#include <LibFetch/Fetch/Infrastructure/FetchTimingInfo.h>
#include <LibURL/URL.h>
#include <LibWebCommon/Fetch/Engine/NetworkActivity.h>
#include <LibWebCommon/Fetch/Engine/NetworkInterception.h>
#include <LibWebCommon/WebDriver/BiDi.h>
#include <LibWebCommon/WebDriver/Error.h>

namespace Web::WebDriver::BiDi {

FETCH_API StringView network_phase_name(Fetch::Engine::NetworkPhase);

FETCH_API bool network_events_enabled(BiDiSessionState const&);

FETCH_API void update_network_activity_observers(Fetch::Engine::NetworkActivityObservers&, BiDiSessionState const&);

FETCH_API NonnullRefPtr<Fetch::Infrastructure::FetchTimingInfo> timing_info_of(Fetch::Engine::Event::ObservedRequest const&);

// The end time of the request the activity reports, or 0 while it has none.
FETCH_API double end_time_of(Fetch::Infrastructure::FetchControlBlock&, Fetch::Engine::Event::FetchNetworkActivity const&);

// https://w3c.github.io/webdriver-bidi/#get-the-network-intercepts
FETCH_API JsonArray get_the_network_intercepts(BiDiSessionState const&, StringView phase, String const& top_level_navigable_id, URL::URL const&);

// https://w3c.github.io/webdriver-bidi/#get-the-fetch-timings
FETCH_API JsonObject get_the_fetch_timings(Fetch::Infrastructure::FetchTimingInfo const&, double end_time, Optional<double> time_origin, double epoch_origin);
FETCH_API JsonObject get_the_fetch_timings(Fetch::Engine::Event::ObservedRequest const&, Fetch::Infrastructure::FetchTimingInfo const&, double end_time);

// https://w3c.github.io/webdriver-bidi/#get-the-request-data
FETCH_API JsonObject get_the_request_data(String const& request_id, Fetch::Engine::Event::ObservedRequest const&, Fetch::Infrastructure::FetchTimingInfo const&, double end_time);

// https://w3c.github.io/webdriver-bidi/#get-the-response-data
FETCH_API JsonObject get_the_response_data(Fetch::Engine::Event::ObservedResponse const&, Fetch::Infrastructure::FetchTimingInfo const&);

FETCH_API ErrorOr<Fetch::Engine::NetworkDecision, Error> network_decision_for_command(StringView method, JsonObject const& params, Fetch::Engine::NetworkPhase blocked_phase);

}
