/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibFetch/Export.h>

namespace Web::Fetch::Infrastructure {

class Request;

}

namespace Web::UpgradeInsecureRequests {

FETCH_API void upgrade_request_to_a_potentially_trustworthy_url_if_appropriate(Fetch::Infrastructure::Request&);

}
