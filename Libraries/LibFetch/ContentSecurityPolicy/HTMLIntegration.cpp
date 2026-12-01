/*
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/ContentSecurityPolicy/Directives/HTMLIntegration.h>
#include <LibFetch/ContentSecurityPolicy/HTMLIntegration.h>
#include <LibURL/Origin.h>
#include <LibWebCommon/ContentSecurityPolicy/Policy.h>
#include <LibWebCommon/ContentSecurityPolicy/PolicyList.h>

namespace Web::ContentSecurityPolicy {

// https://w3c.github.io/webappsec-csp/#should-block-navigation-response
Directives::Directive::Result should_navigation_response_to_navigation_request_of_type_in_target_be_blocked_by_content_security_policy(URL::URL const& navigation_response_url, PolicyList const& response_csp_list, ReadonlySpan<URL::Origin> target_container_document_origins, NavigationResponseViolationReporter const& report_violation)
{
    // 1. Let result be "Allowed".
    auto result = Directives::Directive::Result::Allowed;

    // 2. For each policy of response CSP list:
    for (auto const& policy : response_csp_list.policies()) {
        // Spec Note: Some directives (like frame-ancestors) allow a response’s Content Security Policy to act on the navigation.
        // 1. For each directive of policy:
        for (auto const& directive : policy->directives()) {
            // 1. If directive’s navigation response check returns "Allowed" when executed upon navigation request, type, navigation response, target, "response", and policy skip to the next directive.
            auto directive_result = Directives::navigation_response_check(directive, navigation_response_url, target_container_document_origins, Directives::Directive::CheckType::Response, policy);
            if (directive_result == Directives::Directive::Result::Allowed)
                continue;

            // 2. Otherwise, let violation be the result of executing § 2.4.1 Create a violation object for global, policy, and directive on null, policy, and directive’s name.
            // Spec Note: We use null for the global object, as no global exists: we haven’t processed the navigation to create a Document yet.
            // 3. Set violation’s resource to navigation response’s URL.
            // 4. Execute § 5.5 Report a violation on violation.
            report_violation(policy, directive.name());

            // 5. If policy’s disposition is "enforce", then set result to "Blocked".
            if (policy->disposition() == Policy::Disposition::Enforce)
                result = Directives::Directive::Result::Blocked;
        }
    }

    // 3. For each policy of navigation request’s policy container’s CSP list:
    // NB: No directive's navigation response check acts on the navigation request's own policies.

    // 4. Return result.
    return result;
}

}
