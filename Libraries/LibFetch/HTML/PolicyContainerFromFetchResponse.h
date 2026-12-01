/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <LibFetch/Export.h>
#include <LibWebCommon/HTML/PolicyContainers.h>

namespace Web::Fetch::Infrastructure {

class Response;

}

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/browsers.html#creating-a-policy-container-from-a-fetch-response
[[nodiscard]] FETCH_API NonnullRefPtr<PolicyContainer> create_a_policy_container_from_a_fetch_response(Fetch::Infrastructure::Response const&, RefPtr<PolicyContainer const> blob_url_entry_environment_policy_container, Optional<bool> environment_is_a_non_secure_context);

}
