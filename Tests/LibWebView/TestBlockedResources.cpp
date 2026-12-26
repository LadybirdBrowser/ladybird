/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/ByteString.h>
#include <AK/LexicalPath.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

TEST_CASE(a_blocked_resource_with_a_host_name_that_is_too_long_is_not_listed)
{
    Test::HeadlessTestEnvironment environment { "TestBlockedResources"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto view = WebView::HeadlessWebView::create(TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string())), { 800, 600 });
    NonnullRefPtr client = view->page().client();

    auto report_blocked_script = [&](size_t host_length) {
        auto url = URL::Parser::basic_parse(ByteString::formatted("https://{}.test./", ByteString::repeated('a', host_length - ".test."sv.length())));
        static_cast<WebContentClientStub&>(*client).did_block_resource(view->page().id(), url.release_value(), "script"_string);
    };
    report_blocked_script(255);
    EXPECT_EQ(view->content_blocking_snapshot().blocked_resources.size(), 0u);
    report_blocked_script(254);
    EXPECT_EQ(view->content_blocking_snapshot().blocked_resources.size(), 1u);
}
