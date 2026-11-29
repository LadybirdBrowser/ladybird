/*
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Directive.h>
#include <LibWebCommon/SRI/IntegrityPolicy.h>

namespace Web::SRI {

// https://w3c.github.io/webappsec-subresource-integrity/#should-request-be-blocked-by-integrity-policy
ContentSecurityPolicy::Directives::Directive::Result should_request_be_blocked_by_integrity_policy(NonnullRefPtr<Fetch::Infrastructure::Request>);

}
