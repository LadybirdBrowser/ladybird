/*
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/ContentSecurityPolicy/Directives/DirectiveOperations.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/RustFFI.h>
#include <LibURL/RustIntegration.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Names.h>
#include <LibWebCommon/ContentSecurityPolicy/Policy.h>

namespace Web::ContentSecurityPolicy::Directives {

using Fetch::RustFFI::DirectiveKind;

#define __ENUMERATE_DIRECTIVE_NAME(name, value) \
    static_assert(to_underlying(DirectiveKind::name) == to_underlying(Directive::Kind::name));
ENUMERATE_DIRECTIVE_NAMES
#undef __ENUMERATE_DIRECTIVE_NAME
static_assert(to_underlying(DirectiveKind::Unrecognized) == to_underlying(Directive::Kind::Unrecognized));

static Utf16FlyString const& name_of(DirectiveKind kind)
{
    switch (kind) {
#define __ENUMERATE_DIRECTIVE_NAME(name, value) \
    case DirectiveKind::name:                   \
        return Names::name;
        ENUMERATE_DIRECTIVE_NAMES
#undef __ENUMERATE_DIRECTIVE_NAME
    case DirectiveKind::Unrecognized:
        break;
    }
    VERIFY_NOT_REACHED();
}

// https://w3c.github.io/webappsec-csp/#effective-directive-for-a-request
Optional<Utf16FlyString> get_the_effective_directive_for_request(Fetch::Infrastructure::Request const& request)
{
    auto const& initiator = request.initiator();
    auto const& destination = request.destination();
    DirectiveKind name {};
    if (!Fetch::RustFFI::fetch_csp_get_the_effective_directive_for_request(
            initiator.has_value(), static_cast<Fetch::RustFFI::Initiator>(to_underlying(initiator.value_or({}))),
            destination.has_value(), static_cast<Fetch::RustFFI::Destination>(to_underlying(destination.value_or({}))),
            &name))
        return {};
    return name_of(name);
}

// https://w3c.github.io/webappsec-csp/#match-url-to-source-list
MatchResult does_url_match_source_list_in_origin_with_redirect_count(URL::URL const& url, Vector<Utf16String> const& source_list, URL::Origin const& origin, u8 redirect_count)
{
    Vector<size_t, 16> expressions;
    for (auto const& expression : source_list)
        expressions.append(expression.raw_identity());

    auto rust_url = url.to_rust();
    bool matches = false;
    URL::RustIntegration::lend_origin_to_ffi(origin, [&](URL::FFI::FfiOrigin const& ffi_origin) {
        matches = Fetch::RustFFI::fetch_csp_does_url_match_source_list_in_origin_with_redirect_count(&rust_url, expressions.span(), &ffi_origin, redirect_count);
    });
    return matches ? MatchResult::Matches : MatchResult::DoesNotMatch;
}

// https://w3c.github.io/webappsec-csp/#form-action-pre-navigate
Directive::Result form_action_pre_navigation_check(Directive const& directive, NonnullRefPtr<Fetch::Infrastructure::Request const> request, Directive::NavigationType navigation_type, Policy const& policy)
{
    // 1. Assert: policy is unused in this algorithm.
    // FIXME: File spec issue, because this is not the case. The policy is required to resolve 'self'.

    // 2. If navigation type is "form-submission":
    if (navigation_type == Directive::NavigationType::FormSubmission) {
        // 1. If the result of executing § 6.7.2.5 Does request match source list? on request, this directive’s value,
        //    and a policy, is "Does Not Match", return "Blocked".
        // NB: That is § 6.7.2.7 Does url match source list in origin with redirect count? on request’s current url,
        //     the source list, policy’s self-origin, and request’s redirect count.
        if (does_url_match_source_list_in_origin_with_redirect_count(request->current_url(), directive.value(), policy.self_origin(), request->redirect_count()) == MatchResult::DoesNotMatch)
            return Directive::Result::Blocked;
    }

    // 3. Return "Allowed".
    return Directive::Result::Allowed;
}

}
