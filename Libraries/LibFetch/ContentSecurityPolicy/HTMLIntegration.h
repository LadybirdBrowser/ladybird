/*
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Span.h>
#include <AK/Utf16FlyString.h>
#include <LibFetch/Export.h>
#include <LibURL/Forward.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Directive.h>

namespace Web::ContentSecurityPolicy {

class Policy;
class PolicyList;

// Reports a violation of the named directive of the given policy, with the navigation response's URL as its resource.
using NavigationResponseViolationReporter = Function<void(NonnullRefPtr<Policy const>, Utf16FlyString const& directive_name)>;

// https://w3c.github.io/webappsec-csp/#should-block-navigation-response
// NB: The response is given as its URL, and the target as the origins of its container documents, nearest first.
FETCH_API Directives::Directive::Result should_navigation_response_to_navigation_request_of_type_in_target_be_blocked_by_content_security_policy(URL::URL const& navigation_response_url, PolicyList const& response_csp_list, ReadonlySpan<URL::Origin> target_container_document_origins, NavigationResponseViolationReporter const&);

}
