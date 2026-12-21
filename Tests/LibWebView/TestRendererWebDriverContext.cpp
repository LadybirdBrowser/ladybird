/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/JsonObject.h>
#include <LibTest/TestCase.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace {

WebContentClientStub& stub_of(WebView::WebContentPage& page)
{
    return static_cast<WebContentClientStub&>(page.client());
}

Test::PageResponse respond_with_page(StringView path)
{
    if (path == "/top"sv)
        return { .body = "<!DOCTYPE html><title>top</title>"sv };
    return { .body = "<!DOCTYPE html>frame"sv };
}

}

TEST_CASE(webdriver_context_change_requires_command_owner)
{
    Test::HeadlessTestEnvironment environment { "TestRendererWebDriverContext"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { respond_with_page };

    // The frame is cross-site, so another page hosts it.
    auto view = Test::create_view();
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    view->load_from_browser_ui(server.url("localhost"sv, "/top"sv));
    VERIFY(Test::spin_until([&] { return title == "top"sv; }));
    view->run_javascript(MUST(String::formatted(R"js(
        const frame = document.createElement("iframe");
        frame.onload = () => (document.title = "framed");
        frame.src = "{}";
        document.body.append(frame);
    )js",
        server.url("127.0.0.1"sv, "/frame"sv))));
    VERIFY(Test::spin_until([&] { return title == "framed"sv; }));
    view->on_title_change = nullptr;

    auto& traversable = view->traversable();
    VERIFY(traversable.children().size() == 1);
    auto frame_id = traversable.children().first()->id();
    auto frame_page = traversable.page_hosting(*traversable.children().first());
    auto& top_page = view->page();
    VERIFY(frame_page && frame_page.ptr() != &top_page);

    u64 next_command_id = 1;
    auto run_command_in_top_level_document = [&] {
        auto command_id = next_command_id++;
        view->run_webdriver_content_command(command_id, Web::WebDriver::SessionBrowsingContext::Current, "get_title"_string, JsonValue {}, {});
        return command_id;
    };
    auto run_command_in_frame = [&] {
        auto command_id = next_command_id++;
        view->run_webdriver_bidi_content_command(command_id, frame_id, "browsingContext.unknown"_string, JsonObject {});
        return command_id;
    };

    // The frame's page answers a command that the top-level document's page runs.
    stub_of(*frame_page).webdriver_did_set_current_browsing_context(frame_page->id(), run_command_in_top_level_document(), frame_id);
    EXPECT(!view->webdriver_current_navigable_id().has_value());

    // The frame's page names its own frame, whose container the top-level document's page holds.
    stub_of(*frame_page).webdriver_did_set_current_browsing_context(frame_page->id(), run_command_in_frame(), frame_id);
    EXPECT(!view->webdriver_current_navigable_id().has_value());

    // The top-level document's page switches to the frame.
    stub_of(top_page).webdriver_did_set_current_browsing_context(top_page.id(), run_command_in_top_level_document(), frame_id);
    EXPECT_EQ(view->webdriver_current_navigable_id(), frame_id);

    // The frame's page returns to the top level.
    stub_of(*frame_page).webdriver_did_set_current_browsing_context(frame_page->id(), run_command_in_frame(), traversable.id());
    EXPECT(!view->webdriver_current_navigable_id().has_value());

    EXPECT(top_page.client().is_open() && frame_page->client().is_open());
}
