/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Infrastructure/RequestOrResponseBlocking.h>

namespace Web::Fetch::Infrastructure {

class Request;

[[nodiscard]] FETCH_API RequestOrResponseBlocking block_bad_port(Request const&);

}
