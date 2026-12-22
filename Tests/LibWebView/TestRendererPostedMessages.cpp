/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <LibTest/TestCase.h>
#include <LibWebCommon/HTML/PostedMessageDescriptor.h>
#include <LibWebCommon/HTML/SerializationRecords.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace {

WebContentClientStub& stub_of(WebView::WebContentPage& page)
{
    return static_cast<WebContentClientStub&>(page.client());
}

Web::HTML::EnvironmentId environment_of(WebView::CanonicalDocument const& document)
{
    return document.relevant_global_object().relevant_settings_object().id();
}

Test::PageResponse respond_with_page(StringView path)
{
    if (path == "/top"sv)
        return { .body = "<!DOCTYPE html><title>top</title>"sv };
    return { .body = "<!DOCTYPE html>frame"sv };
}

}

// A posted message's origin is the Hub's record of an environment that the posting process hosts.
TEST_CASE(posted_message_origin_is_of_an_environment_the_poster_hosts)
{
    Test::HeadlessTestEnvironment environment { "TestRendererPostedMessages"sv };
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

    auto& traversable = view->traversable();
    VERIFY(traversable.children().size() == 1);
    auto& frame = *traversable.children().first();
    auto frame_page = traversable.page_hosting(frame);
    VERIFY(frame_page && &frame_page->client() != &view->page().client());

    auto listen = [&] {
        view->run_javascript(R"js(
            for (const type of ["message", "messageerror"])
                addEventListener(type, event => (document.title = `message from ${event.origin}`), { once: true });
            document.title = "listening";
        )js"_string);
        VERIFY(Test::spin_until([&] { return title == "listening"sv; }));
    };
    auto post_from_frame_page = [&](Web::HTML::EnvironmentId incumbent_settings_id, Optional<Web::HTML::EnvironmentId> same_origin_settings_id) {
        Web::HTML::SerializedTransferRecord record;
        auto undefined = Web::HTML::storage_serialization_record_for_undefined();
        record.serialized.data.append(undefined.data.data(), undefined.data.size());
        Web::HTML::PostedMessageDescriptor message {
            .serialize_with_transfer_result = move(record),
            .target_origin = u"*"_utf16,
            .incumbent_settings_id = move(incumbent_settings_id),
            .same_origin_settings_id = move(same_origin_settings_id),
            .source_navigable_id = {},
        };
        stub_of(*frame_page).did_post_message_to_navigable(frame_page->id(), traversable.id(), move(message));
    };

    auto top_level_environment = environment_of(traversable.active_document());
    auto frame_environment = environment_of(frame.active_document());
    auto frame_origin = frame.active_document().origin().serialize();

    // The frame's page names the top-level document's environment, which only the other process hosts, as the one
    // posting, and then as one of the same origin as an environment the Hub does not hold. Messages from one page
    // arrive in order, so the frame's own message arrives after those.
    listen();
    post_from_frame_page(top_level_environment, {});
    post_from_frame_page(Web::HTML::EnvironmentId::generate(), top_level_environment);
    post_from_frame_page(frame_environment, {});
    EXPECT(Test::spin_until([&] { return title.starts_with("message from"sv); }));
    EXPECT_EQ(title, Utf16String::formatted("message from {}", frame_origin));

    // An environment the posting process hosts stands in for one the Hub no longer holds.
    listen();
    post_from_frame_page(Web::HTML::EnvironmentId::generate(), frame_environment);
    EXPECT(Test::spin_until([&] { return title.starts_with("message from"sv); }));
    EXPECT_EQ(title, Utf16String::formatted("message from {}", frame_origin));

    view->on_title_change = nullptr;
    EXPECT(view->page().client().is_open() && frame_page->client().is_open());
}
