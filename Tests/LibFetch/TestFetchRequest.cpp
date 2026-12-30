/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/NetworkPartitionKey.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>

TEST_CASE(a_cloned_request_keeps_its_top_level_navigation_initiator_origin)
{
    auto url = URL::Parser::basic_parse("https://example.com/file"sv).release_value();
    auto request = Web::Fetch::Infrastructure::Request::create();
    request->set_url(url);
    request->set_uses_top_level_navigation_state(true);
    request->set_top_level_navigation_initiator_origin(url.origin());

    auto key = Web::Fetch::Infrastructure::determine_the_network_partition_key(request->clone());
    VERIFY(key.has_value());
    EXPECT(!key->is_cross_site_main_frame_navigation);
}
