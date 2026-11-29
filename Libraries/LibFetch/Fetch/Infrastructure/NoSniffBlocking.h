/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Infrastructure/RequestOrResponseBlocking.h>
#include <LibHTTP/Forward.h>

namespace Web::Fetch::Infrastructure {

class Request;
class Response;

[[nodiscard]] bool determine_nosniff(HTTP::HeaderList const&);
[[nodiscard]] FETCH_API RequestOrResponseBlocking should_response_to_request_be_blocked_due_to_nosniff(Response const&, Request const&);

}
