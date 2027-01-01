/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <LibTest/TestCase.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace {

class TestApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(TestApplication)

public:
    using Test::HeadlessApplication::HeadlessApplication;

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions& request_server_options, WebView::WebContentOptions& web_content_options) override
    {
        Test::HeadlessApplication::create_platform_options(browser_options, request_server_options, web_content_options);
        browser_options.allow_popups = WebView::AllowPopups::Yes;
    }
};

WebContentClientStub& stub_of(WebView::WebContentPage& page)
{
    return static_cast<WebContentClientStub&>(page.client());
}

Test::PageResponse respond_with_page(StringView path)
{
    if (path == "/top"sv)
        return { .body = "<!DOCTYPE html><title>top</title>"sv };
    if (path == "/popup"sv)
        return { .body = "<!DOCTYPE html><script>opener.document.title = 'popup loaded';</script>"sv };
    return { .body = "<!DOCTYPE html>frame"sv };
}

// A page with a cross-site frame, which another process hosts, and a popup that the page opened.
struct PageWithFrameAndPopup {
    explicit PageWithFrameAndPopup(Test::PageServer const& server, StringView frame_sandbox = {})
        : view(Test::create_view())
    {
        view->on_title_change = [this](Utf16String const& new_title) { title = new_title; };
        view->load_from_browser_ui(server.url("localhost"sv, "/top"sv));
        VERIFY(Test::spin_until([&] { return title == "top"sv; }));

        view->run_javascript(MUST(String::formatted(R"js(
            const frame = document.createElement("iframe");
            frame.onload = () => (document.title = "framed");
            {}
            frame.src = "{}";
            document.body.append(frame);
        )js",
            frame_sandbox, server.url("127.0.0.1"sv, "/frame"sv))));
        VERIFY(Test::spin_until([&] { return title == "framed"sv; }));
        VERIFY(traversable().children().size() == 1);
        frame_page = traversable().page_hosting(frame());
        VERIFY(frame_page && &frame_page->client() != &view->page().client());

        auto open_popup = move(view->on_new_web_view);
        view->on_new_web_view = [this, open_popup = move(open_popup)](auto activate_tab, auto hints, auto& popup_traversable) {
            popup_handle = open_popup(activate_tab, hints, popup_traversable);
            return popup_handle;
        };
        view->run_javascript("window.open('/popup', 'popup');"_string);
        VERIFY(Test::spin_until([&] { return title == "popup loaded"sv; }));
        popup_page_of_frame_process = frame_page->client().page_for_traversable(popup());
        VERIFY(popup_page_of_frame_process);
    }

    ~PageWithFrameAndPopup() { view->on_title_change = nullptr; }

    WebView::CanonicalTraversable& traversable() { return view->traversable(); }
    WebView::CanonicalNavigable& frame() { return *traversable().children().first(); }
    WebView::ViewImplementation& popup_view() { return *WebView::ViewImplementation::find_view_by_handle(popup_handle); }
    WebView::CanonicalTraversable& popup() { return popup_view().traversable(); }

    NonnullOwnPtr<WebView::HeadlessWebView> view;
    Utf16String title;
    String popup_handle;
    RefPtr<WebView::WebContentPage> frame_page;
    RefPtr<WebView::WebContentPage> popup_page_of_frame_process;
};

// Makes the requests of window.open() to set the frame as the opener of the popup, and then of the page itself. The page
// and the popup share a process, which answers these in order.
void request_to_set_frame_as_opener(PageWithFrameAndPopup& page)
{
    auto& stub = stub_of(*page.frame_page);
    stub.did_request_set_opener_of_navigable(page.popup_page_of_frame_process->id(), page.popup().id(), page.frame().id());
    stub.did_request_set_opener_of_navigable(page.frame_page->id(), page.traversable().id(), page.frame().id());
    EXPECT(Test::spin_until([&] { return page.traversable().active_browsing_context().opener_browsing_context() == &page.frame().active_browsing_context(); }));
}

}

TEST_CASE(popup_that_is_its_own_opener_is_not_closed_from_a_frame_of_its_first_opener)
{
    Test::HeadlessTestEnvironment environment { "TestRendererOpenerRequests"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    Test::PageServer server { respond_with_page };
    PageWithFrameAndPopup page { server };
    auto request_close = [&] {
        stub_of(*page.frame_page).did_request_close_of_traversable(page.popup_page_of_frame_process->id(), page.popup().id(), page.frame().id(), {});
    };

    page.popup_view().run_javascript("window.open('', '_self');"_string);
    VERIFY(Test::spin_until([&] { return page.popup().active_browsing_context().opener_browsing_context() == &page.popup().active_browsing_context(); }));
    request_close();

    // The popup would report that it is closing before it changes the title.
    Utf16String popup_title;
    page.popup_view().on_title_change = [&](Utf16String const& new_title) { popup_title = new_title; };
    page.popup_view().run_javascript("document.title = 'still open';"_string);
    EXPECT(Test::spin_until([&] { return popup_title == "still open"sv; }));
    EXPECT(!page.popup().replicated_state()->is_closing);
    page.popup_view().on_title_change = nullptr;

    page.view->run_javascript("window.open('', 'popup');"_string);
    VERIFY(Test::spin_until([&] { return page.popup().active_browsing_context().opener_browsing_context() == &page.traversable().active_browsing_context(); }));
    request_close();
    EXPECT(Test::spin_until([&] { return !WebView::ViewImplementation::find_view_by_handle(page.popup_handle).has_value(); }));
}

TEST_CASE(opener_of_another_tab_is_set_only_by_a_navigable_familiar_with_it)
{
    Test::HeadlessTestEnvironment environment { "TestRendererOpenerRequests"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    Test::PageServer server { respond_with_page };
    PageWithFrameAndPopup page { server };

    page.popup_view().run_javascript("opener = null;"_string);
    VERIFY(Test::spin_until([&] { return !page.popup().active_browsing_context().opener_browsing_context(); }));
    request_to_set_frame_as_opener(page);
    EXPECT(!page.popup().active_browsing_context().opener_browsing_context());
    EXPECT(page.view->page().client().is_open() && page.frame_page->client().is_open());
}

TEST_CASE(opener_of_another_tab_is_not_set_by_a_frame_sandboxed_from_navigating_it)
{
    Test::HeadlessTestEnvironment environment { "TestRendererOpenerRequests"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    Test::PageServer server { respond_with_page };
    PageWithFrameAndPopup page { server, "frame.sandbox = 'allow-scripts';"sv };

    EXPECT(page.frame().is_familiar_with(page.popup()));
    request_to_set_frame_as_opener(page);
    EXPECT_EQ(page.popup().active_browsing_context().opener_browsing_context().ptr(), &page.traversable().active_browsing_context());
}
