/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWeb/Page/PageHoverLink.h>

TEST_CASE(hover_reports_follow_pointer_moves_in_input_order)
{
    auto link = Web::PageHoverLink::create();
    Web::UniqueNodeID document { 1 };
    auto reporter = Web::HoverLinkReporter::create(link, document);
    auto url = URL::Parser::basic_parse("https://example.com/"sv).release_value();
    reporter->set_base(url, "UTF-8"_utf16);
    reporter->set_link(1, "/"_utf16);

    reporter->report(1, 1);
    reporter->report(0, 2);
    reporter->report(1, 3);
    link->request({}, document, 2);
    EXPECT(link->current() == url);

    link->request(url, document, 4);
    reporter->withdraw(3);
    EXPECT(link->current() == url);

    link->request({}, document, 4);
    EXPECT(!link->has_link());
    reporter->report(1, 3);
    EXPECT(!link->has_link());

    reporter->report(1, 5);
    link->withdraw(document);
    EXPECT(!link->has_link());

    link->reset_for_testing();
    reporter->report(1, 1);
    EXPECT(link->current() == url);
}
