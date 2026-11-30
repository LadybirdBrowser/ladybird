/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Loader/LoaderConfig.h>

namespace Web::Fetch::Fetching {

// https://fetch.spec.whatwg.org/#concept-fetch
// The step of fetch that gives the request an `Accept` header if it has none.
FETCH_API void append_accept_header_if_missing(Infrastructure::Request&);

// https://fetch.spec.whatwg.org/#concept-fetch
// The step of fetch that gives the request an `Accept-Language` header if it has none.
// NB: The WebSocket opening handshake does not go through fetch yet, so it runs this step on its own.
FETCH_API void append_accept_language_header_if_missing(Infrastructure::Request&, LoaderConfig const&);

}
