/*
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibFetch/ContentSecurityPolicy/FetchIntegration.h>
#include <LibFetch/ContentSecurityPolicy/RequestViolation.h>
#include <LibURL/Forward.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Directive.h>
#include <LibWebCommon/ContentSecurityPolicy/RemoteViolationDirective.h>
#include <LibWebCommon/ContentSecurityPolicy/SerializedPolicy.h>

namespace Web::ContentSecurityPolicy {

void report_a_violation_of_a_request(HTML::EnvironmentSettingsObject&, RequestViolation const&);
[[nodiscard]] ViolationReporter violation_reporter_for_request(HTML::EnvironmentSettingsObject&, NonnullRefPtr<Fetch::Infrastructure::Request>);
void report_a_violation_found_in_another_process(HTML::EnvironmentSettingsObject&, u64 policy_index, Utf16FlyString const& directive, URL::URL resource);
WEB_API void report_a_violation_found_in_another_process(HTML::EnvironmentSettingsObject&, u64 policy_index, RemoteViolationDirective, URL::URL resource);
WEB_API void report_a_navigation_response_violation(HTML::EnvironmentSettingsObject&, SerializedPolicy const&, Utf16FlyString const& directive, URL::URL resource);

// Whether should navigation request of type be blocked by Content Security Policy? returns "Blocked".
// https://w3c.github.io/webappsec-csp/#should-block-navigation-request
[[nodiscard]] bool navigation_request_is_blocked(NonnullRefPtr<Fetch::Infrastructure::Request> navigation_request, Directives::NavigationType, Page&);

// Whether is base allowed for document? returns "Blocked".
// https://w3c.github.io/webappsec-csp/#allow-base-for-document
[[nodiscard]] bool base_is_blocked_for_document(URL::URL const& base, DOM::Document const&);

}
