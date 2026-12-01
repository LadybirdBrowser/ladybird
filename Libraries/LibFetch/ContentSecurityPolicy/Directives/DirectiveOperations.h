/*
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <AK/Utf16View.h>
#include <AK/Vector.h>
#include <LibFetch/Export.h>
#include <LibURL/Forward.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Directive.h>

namespace Web::Fetch::Infrastructure {

class Request;
class Response;

}

namespace Web::ContentSecurityPolicy {

class Policy;

}

namespace Web::ContentSecurityPolicy::Directives {

enum class [[nodiscard]] ShouldExecute {
    No,
    Yes,
};

enum class [[nodiscard]] MatchResult {
    DoesNotMatch,
    Matches,
};

[[nodiscard]] Optional<Utf16FlyString> get_the_effective_directive_for_request(NonnullRefPtr<Fetch::Infrastructure::Request const> request);
[[nodiscard]] FETCH_API Vector<Utf16FlyString> get_fetch_directive_fallback_list(Optional<Utf16FlyString> directive_name);
FETCH_API ShouldExecute should_fetch_directive_execute(Optional<Utf16FlyString> effective_directive_name, Utf16FlyString const& directive_name, Policy const& policy);

MatchResult does_url_match_expression_in_origin_with_redirect_count(URL::URL const& url, Utf16View expression, URL::Origin const& origin, u8 redirect_count);
FETCH_API MatchResult does_url_match_source_list_in_origin_with_redirect_count(URL::URL const& url, Vector<Utf16String> const& source_list, URL::Origin const& origin, u8 redirect_count);

FETCH_API MatchResult does_request_match_source_list(NonnullRefPtr<Fetch::Infrastructure::Request const> request, Vector<Utf16String> const& source_list, Policy const& policy);
MatchResult does_response_match_source_list(NonnullRefPtr<Fetch::Infrastructure::Response const> response, NonnullRefPtr<Fetch::Infrastructure::Request const> request, Vector<Utf16String> const& source_list, Policy const& policy);
MatchResult does_nonce_match_source_list(Utf16View nonce, Vector<Utf16String> const& source_list);

Directive::Result script_directives_pre_request_check(NonnullRefPtr<Fetch::Infrastructure::Request const> request, Directive const& directive, Policy const& policy);
Directive::Result script_directives_post_request_check(NonnullRefPtr<Fetch::Infrastructure::Request const> request, NonnullRefPtr<Fetch::Infrastructure::Response const> response, Directive const& directive, Policy const& policy);

FETCH_API Directive::Result form_action_pre_navigation_check(Directive const& directive, NonnullRefPtr<Fetch::Infrastructure::Request const> request, Directive::NavigationType navigation_type, Policy const& policy);

}
