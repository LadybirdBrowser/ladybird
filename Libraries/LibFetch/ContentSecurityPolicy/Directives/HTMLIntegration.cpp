/*
 * Copyright (c) 2024-2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/ContentSecurityPolicy/Directives/DirectiveOperations.h>
#include <LibFetch/ContentSecurityPolicy/Directives/HTMLIntegration.h>
#include <LibURL/Origin.h>
#include <LibURL/Parser.h>
#include <LibURL/URL.h>
#include <LibWebCommon/ContentSecurityPolicy/Policy.h>
#include <LibWebCommon/Fetch/Infrastructure/URL.h>

namespace Web::ContentSecurityPolicy::Directives {

// https://w3c.github.io/webappsec-csp/#frame-ancestors-navigation-response
static Directive::Result frame_ancestors_navigation_response_check(Directive const& directive, URL::URL const& navigation_response_url, ReadonlySpan<URL::Origin> target_container_document_origins, Directive::CheckType check_type, Policy const& policy)
{
    // 1. If navigation response’s URL is local, return "Allowed".
    if (Fetch::Infrastructure::is_local_url(navigation_response_url))
        return Directive::Result::Allowed;

    // 2. Assert: request, navigation response, and navigation type, are unused from this point forward in this
    //    algorithm, as frame-ancestors is concerned only with navigation response’s frame-ancestors directive.

    // 3. If check type is "source", return "Allowed".
    // Spec Note: The 'frame-ancestors' directive is relevant only to the target navigable and it has no impact on the
    //            request’s context.
    if (check_type == Directive::CheckType::Source)
        return Directive::Result::Allowed;

    // 4. If target is not a child navigable, return "Allowed".
    if (target_container_document_origins.is_empty())
        return Directive::Result::Allowed;

    // 5. Let current be target.
    // 6. While current is a child navigable:
    //     1. Let document be current’s container document.
    //     4. Set current to document’s node navigable.
    for (auto const& document_origin : target_container_document_origins) {
        // 2. Let origin be the result of executing the URL parser on the ASCII serialization of document’s origin.
        auto serialized_origin = document_origin.serialize();
        auto origin = URL::Parser::basic_parse(serialized_origin);

        // AD-HOC: If the origin is opaque, serialization produces "null" which fails URL parsing.
        //         All major engines block in this case, as an opaque origin can never match any source expression.
        if (!origin.has_value())
            return Directive::Result::Blocked;

        // 3. If § 6.7.2.7 Does url match source list in origin with redirect count? returns Does Not Match when
        //    executed upon origin, this directive’s value, policy’s self-origin, and 0, return "Blocked".
        if (does_url_match_source_list_in_origin_with_redirect_count(origin.value(), directive.value(), policy.self_origin(), 0) == MatchResult::DoesNotMatch)
            return Directive::Result::Blocked;
    }

    // 7. Return "Allowed".
    return Directive::Result::Allowed;
}

Directive::Result navigation_response_check(Directive const& directive, URL::URL const& navigation_response_url, ReadonlySpan<URL::Origin> target_container_document_origins, Directive::CheckType check_type, Policy const& policy)
{
    if (directive.kind() == Directive::Kind::FrameAncestors)
        return frame_ancestors_navigation_response_check(directive, navigation_response_url, target_container_document_origins, check_type, policy);
    return Directive::Result::Allowed;
}

}
