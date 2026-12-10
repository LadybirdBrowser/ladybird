/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Infrastructure/RequestOrResponseBlocking.h>
#include <LibURL/Forward.h>
#include <LibWebCommon/HTML/EmbedderPolicy.h>

namespace Web::Fetch::Infrastructure {

class Request;
class Response;

}

namespace Web::Fetch::Fetching {

[[nodiscard]] bool cors_check(Infrastructure::Request const&, Infrastructure::Response const&);
[[nodiscard]] FETCH_API bool tao_check(Infrastructure::Request const&, Infrastructure::Response const&);
[[nodiscard]] FETCH_API bool navigation_tao_check(Infrastructure::Response const&, URL::Origin const& destination_origin);

enum class ForNavigation : u8 {
    No,
    Yes,
};

[[nodiscard]] FETCH_API Infrastructure::RequestOrResponseBlocking cross_origin_resource_policy_check(URL::Origin const&, HTML::EmbedderPolicy const&, Infrastructure::Response const&, ForNavigation = ForNavigation::No);

}
