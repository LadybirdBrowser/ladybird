/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <LibTest/TestCase.h>
#include <LibWebCommon/CSS/StyleSheetIdentifier.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace {

using View = WebView::HeadlessWebView;

struct Message {
    StringView name;
    // Calls the function once the message's reply arrives.
    Function<void(View&, Function<void()>)> send;
    bool has_reply { true };
};

Message without_reply(StringView name, Function<void(View&)> send)
{
    return { name, [send = move(send)](View& view, auto) { send(view); }, false };
}

// These requests go to the page itself, since a view cancels its own requests once it shows another page.
auto expect_answer(Function<void()> replied)
{
    return [replied = move(replied)](auto reply) {
        EXPECT(!reply.is_error());
        replied();
    };
}

auto expect_failure(Function<void()> replied)
{
    return [replied = move(replied)](auto reply) {
        EXPECT(reply.is_error());
        replied();
    };
}

// The page's process unloads its document before the browser moves the tab to the page of the next one. The title that
// the unload event handler sets reaches the browser in between, so what the browser sends then finds the old page
// without its document.
void send_to_unloaded_page(Test::PageServer const& server, Message& message)
{
    auto view = Test::create_view();
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    view->load_from_browser_ui(server.url("127.0.0.1"sv, "/page"sv));
    VERIFY(Test::spin_until([&] { return title == "page"sv; }));

    // The popup keeps the process that hosted the page.
    OwnPtr<View> popup;
    Utf16String popup_title;
    view->on_new_web_view = [&](auto, auto, WebView::CanonicalTraversable& traversable) {
        popup = View::create_child(*view, traversable);
        popup->on_title_change = [&](Utf16String const& new_title) { popup_title = new_title; };
        return popup->handle();
    };
    view->run_javascript("window.open('/popup')"_string);
    VERIFY(Test::spin_until([&] { return popup_title == "popup"sv; }));
    NonnullRefPtr client = view->page().client();
    VERIFY(&popup->page().client() == client.ptr());

    bool sent = false;
    bool replied = false;
    view->on_title_change = [&](Utf16String const& new_title) {
        title = new_title;
        if (title != "unloading"sv)
            return;
        VERIFY(&view->page().client() == client.ptr());
        message.send(*view, [&] { replied = true; });
        sent = true;
    };
    view->load_from_browser_ui(server.url("localhost"sv, "/next"sv));
    VERIFY(Test::spin_until([&] { return title == "next"sv || !client->is_open(); }));
    VERIFY(sent);

    if (client->is_open())
        popup->run_javascript("document.title = 'still running'"_string);
    bool finished = Test::spin_until([&] {
        return !client->is_open() || (popup_title == "still running"sv && (replied || !message.has_reply));
    });
    if (!finished || !client->is_open())
        warnln("FAIL: {}: {}", message.name, client->is_open() ? "no reply"sv : "the process crashed"sv);
    EXPECT(finished && client->is_open());
}

void send_each_to_unloaded_page(StringView environment_name, Span<Message> messages)
{
    Test::HeadlessTestEnvironment environment { environment_name };
    Array arguments { "--allow-popups"sv };
    auto app = TRY_OR_FAIL(environment.create_application(arguments));
    Test::PageServer server { [](StringView path) -> Test::PageResponse {
        if (path == "/page"sv)
            return { .body = "<!DOCTYPE html><title>page</title><script>onunload = () => (document.title = 'unloading')</script>"sv };
        if (path == "/popup"sv)
            return { .body = "<!DOCTYPE html><title>popup</title>"sv };
        return { .body = "<!DOCTYPE html><title>next</title>"sv };
    } };
    for (auto& message : messages)
        send_to_unloaded_page(server, message);
}

}

TEST_CASE(browser_actions_on_a_page_whose_document_was_unloaded)
{
    Array messages {
        without_reply("reset zoom"sv, [](auto& view) { view.reset_zoom(); }),
        without_reply("exit fullscreen"sv, [](auto& view) { view.exit_fullscreen(); }),
        without_reply("view source"sv, [](auto& view) { view.get_source(); }),
        without_reply("run JavaScript"sv, [](auto& view) { view.run_javascript("1"_string); }),
        Message { "hit test for Inspect Element"sv, [](auto& view, auto replied) {
                     view.page().async_get_node_id_at_position({ 10, 10 }, expect_answer(move(replied)));
                 } },
        Message { "screenshot"sv, [](auto& view, auto replied) {
                     auto request_id = WebView::Application::the().request_screenshot(view.page(), [replied = move(replied)](auto screenshot) {
                         EXPECT(!screenshot.has_value());
                         replied();
                     });
                     view.page().async_take_document_screenshot(request_id, false);
                 } },
        Message { "page info"sv, [](auto& view, auto replied) {
                     auto everything = WebView::PageInfoType::Text | WebView::PageInfoType::LayoutTree | WebView::PageInfoType::StackingContextTree | WebView::PageInfoType::DisplayList | WebView::PageInfoType::AccessibilityTree;
                     view.page().async_request_internal_page_info(everything, expect_answer(move(replied)));
                 } },
    };
    send_each_to_unloaded_page("TestMessagesToUnloadedPageActions"sv, messages);
}

TEST_CASE(debug_requests_to_a_page_whose_document_was_unloaded)
{
    Vector<Message> messages;
    for (auto request : { "dump-session-history"sv, "dump-display-list"sv, "dump-dom-tree"sv, "dump-layout-tree"sv, "dump-stacking-context-tree"sv, "dump-style-sheets"sv, "dump-all-resolved-styles"sv, "dump-local-storage"sv, "dump-session-storage"sv })
        messages.append(without_reply(request, [request](auto& view) { view.debug_request(request); }));
    send_each_to_unloaded_page("TestMessagesToUnloadedPageDebugRequests"sv, messages);
}

TEST_CASE(devtools_requests_to_a_page_whose_document_was_unloaded)
{
    Array messages {
        Message { "DOM tree"sv, [](auto& view, auto replied) {
                     view.page().async_inspect_dom_tree(expect_failure(move(replied)));
                 } },
        Message { "storage"sv, [](auto& view, auto replied) {
                     view.page().async_inspect_storage(Web::StorageAPI::StorageEndpointType::LocalStorage, expect_answer(move(replied)));
                 } },
        Message { "IndexedDB storage"sv, [](auto& view, auto replied) {
                     view.page().async_inspect_indexed_databases(Web::IndexedDB::InspectionRequest::InspectStorage, String {}, JsonValue {}, JsonValue {}, expect_answer(move(replied)));
                 } },
        Message { "IndexedDB objects"sv, [](auto& view, auto replied) {
                     view.page().async_inspect_indexed_databases(Web::IndexedDB::InspectionRequest::InspectObjects, "host"_string, JsonValue {}, JsonValue {}, expect_answer(move(replied)));
                 } },
        Message { "IndexedDB database deletion"sv, [](auto& view, auto replied) {
                     view.page().async_inspect_indexed_databases(Web::IndexedDB::InspectionRequest::DeleteDatabase, "host"_string, "name"_string, JsonValue {}, expect_failure(move(replied)));
                 } },
        Message { "IndexedDB object store clearing"sv, [](auto& view, auto replied) {
                     view.page().async_inspect_indexed_databases(Web::IndexedDB::InspectionRequest::ClearObjectStore, "host"_string, "name"_string, JsonValue {}, expect_failure(move(replied)));
                 } },
        Message { "IndexedDB record deletion"sv, [](auto& view, auto replied) {
                     view.page().async_inspect_indexed_databases(Web::IndexedDB::InspectionRequest::DeleteRecord, "host"_string, "name"_string, JsonValue {}, expect_failure(move(replied)));
                 } },
        Message { "style sheets"sv, [](auto& view, auto replied) {
                     view.page().async_list_style_sheets(expect_answer(move(replied)));
                 } },
        Message { "style sheet source"sv, [](auto& view, auto replied) {
                     view.page().async_request_style_sheet_source({ .type = Web::CSS::StyleSheetIdentifier::Type::UserStyle }, expect_failure(move(replied)));
                 } },
        Message { "URL resolution"sv, [](auto& view, auto replied) {
                     view.page().async_resolve_dom_node_url({}, "/"_string, expect_answer(move(replied)));
                 } },
        Message { "node removal"sv, [](auto& view, auto replied) {
                     view.page().async_remove_dom_node(1, expect_answer(move(replied)));
                 } },
    };
    send_each_to_unloaded_page("TestMessagesToUnloadedPageDevTools"sv, messages);
}
