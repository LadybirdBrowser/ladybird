/*
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <LibFetch/Export.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Directive.h>

namespace Web::Fetch::Infrastructure {

class Request;
class Response;

}

namespace Web::ContentSecurityPolicy {

class Policy;
class PolicyList;

// Reports the violation for the request being checked and the given policy.
using ViolationReporter = Function<void(NonnullRefPtr<Policy const>)>;

// https://w3c.github.io/webappsec-csp/#abstract-opdef-parse-a-responses-content-security-policies
[[nodiscard]] FETCH_API PolicyList parse_a_responses_content_security_policies(Fetch::Infrastructure::Response const&);

// https://w3c.github.io/webappsec-csp/#report-for-request
FETCH_API void report_content_security_policy_violations_for_request(Fetch::Infrastructure::Request const&, ViolationReporter const&);

// https://w3c.github.io/webappsec-csp/#should-block-request
FETCH_API Directives::Directive::Result should_request_be_blocked_by_content_security_policy(Fetch::Infrastructure::Request const&, ViolationReporter const&);

// https://w3c.github.io/webappsec-csp/#should-block-response
Directives::Directive::Result should_response_to_request_be_blocked_by_content_security_policy(Fetch::Infrastructure::Response const&, Fetch::Infrastructure::Request const&, ViolationReporter const&);

}
