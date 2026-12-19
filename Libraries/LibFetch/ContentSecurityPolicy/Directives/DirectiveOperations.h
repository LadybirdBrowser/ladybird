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
#include <AK/Vector.h>
#include <LibFetch/Export.h>
#include <LibURL/Forward.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Directive.h>

namespace Web::Fetch::Infrastructure {

class Request;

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

// NB: libfetch_rust runs these algorithms, see LibFetch/Rust/src/content_security_policy/directives.rs.
[[nodiscard]] Optional<Utf16FlyString> get_the_effective_directive_for_request(Fetch::Infrastructure::Request const&);
[[nodiscard]] FETCH_API Vector<Utf16FlyString> get_fetch_directive_fallback_list(Optional<Utf16FlyString> directive_name);
FETCH_API ShouldExecute should_fetch_directive_execute(Optional<Utf16FlyString> effective_directive_name, Utf16FlyString const& directive_name, Policy const& policy);
FETCH_API MatchResult does_url_match_source_list_in_origin_with_redirect_count(URL::URL const& url, Vector<Utf16String> const& source_list, URL::Origin const& origin, u8 redirect_count);

FETCH_API Directive::Result form_action_pre_navigation_check(Directive const& directive, NonnullRefPtr<Fetch::Infrastructure::Request const> request, Directive::NavigationType navigation_type, Policy const& policy);

}
