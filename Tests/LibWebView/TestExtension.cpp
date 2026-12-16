/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/Extension.h>

TEST_CASE(private_pages_cannot_start_a_web_auth_flow)
{
    constexpr auto arguments = R"([{"url":"https://example.org/"}])"sv;
    auto check = [&](WebView::IsPrivate is_private) {
        return WebView::Extension::check_api_request(is_private, "identity"sv, "launchWebAuthFlow"sv, arguments.length());
    };
    EXPECT(!check(WebView::IsPrivate::No).has_value());
    EXPECT_EQ(check(WebView::IsPrivate::Yes), "Identity API is disabled in incognito windows."sv);
}
