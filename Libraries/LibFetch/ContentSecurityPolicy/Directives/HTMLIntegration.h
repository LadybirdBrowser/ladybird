/*
 * Copyright (c) 2024-2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Span.h>
#include <LibFetch/Export.h>
#include <LibURL/Forward.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Directive.h>

namespace Web::ContentSecurityPolicy {

class Policy;

}

namespace Web::ContentSecurityPolicy::Directives {

// https://w3c.github.io/webappsec-csp/#directive-navigation-response-check
// A navigation response check, which takes a request, a navigation type string ("form-submission" or "other"), a
// response, a navigable, a check type string ("source" or "response"), and a policy as arguments, and is executed
// during § 4.2.5 Should navigation response to navigation request of type in target be blocked by Content Security
// Policy?. It returns "Allowed" unless otherwise specified.
// NB: The response is given as its URL, and the navigable as the origins of its container documents, nearest first.
FETCH_API Directive::Result navigation_response_check(Directive const&, URL::URL const& navigation_response_url, ReadonlySpan<URL::Origin> target_container_document_origins, Directive::CheckType, Policy const&);

}
