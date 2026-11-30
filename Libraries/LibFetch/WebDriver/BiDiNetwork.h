/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Engine/NetworkActivity.h>
#include <LibFetch/Fetch/Infrastructure/FetchTimingInfo.h>
#include <LibHTTP/Forward.h>

namespace Web::WebDriver::BiDi {

// https://w3c.github.io/webdriver-bidi/#serialize-header
FETCH_API JsonArray serialize_headers(HTTP::HeaderList const&);

FETCH_API u64 headers_size(HTTP::HeaderList const&);

// https://w3c.github.io/webdriver-bidi/#get-the-response-data
FETCH_API JsonObject get_the_response_data(Fetch::Engine::Event::ObservedResponse const&, Fetch::Infrastructure::FetchTimingInfo const&);

}
