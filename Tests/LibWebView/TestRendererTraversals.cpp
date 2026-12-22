/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <LibTest/TestCase.h>
#include <LibWebCommon/HTML/HistoryOperation.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/UIEvents/MouseButton.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace {

using View = WebView::HeadlessWebView;

WebContentClientStub& stub_of(WebView::WebContentPage& page)
{
    return static_cast<WebContentClientStub&>(page.client());
}

Web::HTML::CrossProcessId fresh_id(WebView::WebContentPage& page)
{
    return Test::next_renderer_allocated_id(page.client());
}

Test::PageResponse respond_with_page(StringView path)
{
    if (path == "/top"sv)
        return { .body = "<!DOCTYPE html><title>top</title>"sv };
    if (path == "/first"sv)
        return { .body = "<!DOCTYPE html><title>first</title>"sv };
    return { .body = "<!DOCTYPE html>frame"sv };
}

// Loads the top-level document and gives it entries #2 and #3, at the last of which the tab is.
NonnullOwnPtr<View> open_tab_with_three_entries(Test::PageServer const& server)
{
    auto view = Test::create_view();
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    view->load_from_browser_ui(server.url("localhost"sv, "/top"sv));
    VERIFY(Test::spin_until([&] { return title == "top"sv; }));
    view->on_title_change = nullptr;

    auto& traversable = view->traversable();
    view->run_javascript("history.pushState(null, '', '#2'); history.pushState(null, '', '#3');"_string);
    VERIFY(Test::spin_until([&] { return traversable.active_document_url().fragment() == "3"sv; }));
    return view;
}

// The next navigate event is intercepted by a precommit handler that holds it until the page calls commit(). The
// title says when the handler started and when the event was aborted.
void define_hold_next_navigation(View& view)
{
    view.run_javascript(R"js(
        window.hold_next_navigation = name => {
            navigation.addEventListener("navigate", event => {
                event.signal.addEventListener("abort", () => (document.title = `${name} aborted`));
                event.intercept({
                    precommitHandler: () => new Promise(resolve => {
                        window.commit = resolve;
                        document.title = `${name} held`;
                    }),
                });
            }, { once: true });
        };
    )js"_string);
}

void click(View& view)
{
    for (auto type : { Web::MouseEvent::Type::MouseDown, Web::MouseEvent::Type::MouseUp }) {
        view.enqueue_input_event(Web::MouseEvent {
            .type = type,
            .position = { 10, 10 },
            .screen_position = { 10, 10 },
            .button = Web::UIEvents::MouseButton::Primary,
            .buttons = type == Web::MouseEvent::Type::MouseDown ? Web::UIEvents::MouseButton::Primary : Web::UIEvents::MouseButton::None,
            .click_count = 1,
            .browser_data = nullptr,
        });
    }
}

}

TEST_CASE(traversal_initiator_must_be_hosted_by_sender)
{
    Test::HeadlessTestEnvironment environment { "TestRendererTraversals"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { respond_with_page };
    auto view = open_tab_with_three_entries(server);
    auto& traversable = view->traversable();
    auto& top_page = view->page();

    // The frame is cross-site, so another page hosts it.
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    view->run_javascript(MUST(String::formatted(R"js(
        const frame = document.createElement("iframe");
        frame.onload = () => (document.title = "framed");
        frame.src = "{}";
        document.body.append(frame);
    )js",
        server.url("127.0.0.1"sv, "/frame"sv))));
    VERIFY(Test::spin_until([&] { return title == "framed"sv; }));
    view->on_title_change = nullptr;
    VERIFY(traversable.children().size() == 1);
    auto frame_page = traversable.page_hosting(*traversable.children().first());
    VERIFY(frame_page && frame_page.ptr() != &top_page);

    auto entries = traversable.session_history().get_session_history_entries(traversable);
    VERIFY(entries.has_value() && entries->size() == 3);
    auto first_entry_key = entries->first()->navigation_api_key;

    // The frame's page names the top-level traversable, whose document it does not host, as the initiator of traversals
    // to the first entry.
    auto snapshot = Web::HTML::create_navigation_source_snapshot_without_a_source_document();
    auto& frame_stub = stub_of(*frame_page);
    frame_stub.request_history_operation(frame_page->id(), fresh_id(*frame_page),
        Web::TraverseByDeltaHistoryOperationParameters { .delta = -2, .initiator_to_check = traversable.id(), .source_snapshot_params = snapshot });
    frame_stub.request_history_operation(frame_page->id(), fresh_id(*frame_page),
        Web::NavigationAPITraverseHistoryOperationParameters { .navigable_id = traversable.id(), .key = first_entry_key, .source_snapshot_params = snapshot });
    EXPECT(frame_page->client().is_open());

    // Had a traversal to the first entry run, going back would find no entry.
    view->run_javascript("history.back()"_string);
    EXPECT(Test::spin_until([&] { return traversable.active_document_url().fragment() != "3"sv; }));
    EXPECT_EQ(traversable.active_document_url().fragment(), "2"sv);

    stub_of(top_page).request_history_operation(top_page.id(), fresh_id(top_page),
        Web::NavigationAPITraverseHistoryOperationParameters { .navigable_id = traversable.id(), .key = first_entry_key, .source_snapshot_params = snapshot });
    EXPECT(Test::spin_until([&] { return !traversable.active_document_url().fragment().has_value(); }));
    EXPECT(top_page.client().is_open());
}

TEST_CASE(resumption_requires_a_paused_traversal)
{
    Test::HeadlessTestEnvironment environment { "TestRendererTraversals"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { respond_with_page };
    auto view = open_tab_with_three_entries(server);
    auto& traversable = view->traversable();
    auto& page = view->page();

    stub_of(page).request_history_operation(page.id(), fresh_id(page), Web::ResumeTraverseHistoryOperationParameters { .check_id = fresh_id(page) });
    stub_of(page).request_history_operation(page.id(), fresh_id(page), Web::ResumeTraverseHistoryOperationParameters { .check_id = app->allocate_ui_process_cross_process_id() });

    view->run_javascript(R"js(
        navigation.addEventListener("navigate", event => event.intercept(), { once: true });
        history.back();
    )js"_string);
    EXPECT(Test::spin_until([&] { return traversable.active_document_url().fragment() != "3"sv; }));
    EXPECT_EQ(traversable.active_document_url().fragment(), "2"sv);

    // Had a forged resumption run, the tab would not be one entry back. The page is not told it misbehaved, as the
    // traversal it paused may have been taken by a newer one.
    Test::spin_until([&] { return traversable.active_document_url().fragment() != "2"sv; }, AK::Duration::from_milliseconds(500));
    EXPECT_EQ(traversable.active_document_url().fragment(), "2"sv);
    EXPECT(page.client().is_open());
}

TEST_CASE(intercepted_traversal_resumption)
{
    Test::HeadlessTestEnvironment environment { "TestRendererTraversals"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { respond_with_page };
    auto view = open_tab_with_three_entries(server);
    auto& traversable = view->traversable();
    auto fragment_is = [&](Optional<StringView> fragment) {
        auto actual = traversable.active_document_url().fragment();
        return fragment.has_value() ? actual == *fragment : !actual.has_value();
    };
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    auto title_is = [&](StringView expected) { return Test::spin_until([&] { return title == expected; }); };

    define_hold_next_navigation(*view);

    // The traversal back stays at its entry while the handler holds it, and resumes once the handler settles.
    view->run_javascript("hold_next_navigation('first'); history.back();"_string);
    EXPECT(title_is("first held"sv));
    EXPECT(fragment_is("3"sv));
    view->run_javascript("commit();"_string);
    EXPECT(Test::spin_until([&] { return fragment_is("2"sv); }));

    // The navigate event of a traversal back is aborted before its handler settles. Had the traversal resumed, to the
    // first entry, the traversal forward after it would end at the second entry rather than the third.
    view->run_javascript("hold_next_navigation('second'); history.back();"_string);
    EXPECT(title_is("second held"sv));
    EXPECT(fragment_is("2"sv));
    view->run_javascript("window.stop();"_string);
    EXPECT(title_is("second aborted"sv));
    view->run_javascript("commit();"_string);
    view->run_javascript("history.forward();"_string);
    EXPECT(Test::spin_until([&] { return fragment_is("3"sv); }));

    // A traversal back is held, and a traversal to the first entry takes its place. Had the held traversal resumed, to
    // the second entry, the traversal two entries forward after it would find no entry.
    view->run_javascript("hold_next_navigation('third'); history.back();"_string);
    EXPECT(title_is("third held"sv));
    EXPECT(fragment_is("3"sv));
    view->run_javascript("history.go(-2);"_string);
    EXPECT(title_is("third aborted"sv));
    EXPECT(Test::spin_until([&] { return fragment_is({}); }));
    view->run_javascript("commit();"_string);
    view->run_javascript("history.go(2);"_string);
    EXPECT(Test::spin_until([&] { return fragment_is("3"sv); }));

    view->on_title_change = nullptr;
    EXPECT(view->page().client().is_open());
}

// A traversal canceled by beforeunload fires no navigate event, so the traversal held before it still resumes.
TEST_CASE(held_traversal_resumes_after_a_traversal_canceled_by_beforeunload)
{
    Test::HeadlessTestEnvironment environment { "TestRendererTraversals"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { respond_with_page };
    auto view = Test::create_view();
    auto& traversable = view->traversable();
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    auto title_is = [&](StringView expected) { return Test::spin_until([&] { return title == expected; }); };
    auto url_is = [&](StringView path, Optional<StringView> fragment) {
        auto expected = server.url("localhost"sv, path);
        expected.set_fragment(fragment);
        return traversable.active_document_url() == expected;
    };

    view->load_from_browser_ui(server.url("localhost"sv, "/first"sv));
    VERIFY(title_is("first"sv));
    view->load_from_browser_ui(server.url("localhost"sv, "/top"sv));
    VERIFY(title_is("top"sv));
    view->run_javascript(R"js(
        history.pushState(null, "", "#2");
        onbeforeunload = event => event.preventDefault();
        onclick = () => (document.title = "activated");
    )js"_string);
    VERIFY(Test::spin_until([&] { return url_is("/top"sv, "2"sv); }));
    click(*view);
    VERIFY(title_is("activated"sv));

    size_t prompt_count = 0;
    view->on_request_before_unload = [&](auto const&, auto on_complete) {
        ++prompt_count;
        on_complete(false);
    };

    define_hold_next_navigation(*view);
    view->run_javascript("hold_next_navigation('back'); history.back();"_string);
    EXPECT(title_is("back held"sv));
    view->run_javascript("history.go(-2);"_string);
    EXPECT(Test::spin_until([&] { return prompt_count == 1; }));
    EXPECT(url_is("/top"sv, "2"sv));

    view->run_javascript("commit();"_string);
    EXPECT(Test::spin_until([&] { return url_is("/top"sv, {}); }));
    EXPECT_EQ(title, "back held"_utf16);

    view->on_title_change = nullptr;
    view->on_request_before_unload = nullptr;
    EXPECT(view->page().client().is_open());
}

// The page is asked whether to cancel a traversal, and a newer one supersedes it before the page has replied.
TEST_CASE(superseded_traversal_does_not_resume)
{
    Test::HeadlessTestEnvironment environment { "TestRendererTraversals"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { respond_with_page };
    auto view = Test::create_view();
    auto& traversable = view->traversable();
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    auto title_is = [&](StringView expected) { return Test::spin_until([&] { return title == expected; }); };

    view->load_from_browser_ui(server.url("localhost"sv, "/first"sv));
    VERIFY(title_is("first"sv));
    view->load_from_browser_ui(server.url("localhost"sv, "/top"sv));
    VERIFY(title_is("top"sv));
    view->run_javascript(R"js(
        history.pushState(null, "", "#2");
        onbeforeunload = event => event.preventDefault();
        onclick = () => (document.title = "activated");
        navigation.addEventListener("navigate", event => {
            event.intercept({ precommitHandler: () => new Promise(resolve => (window.commit = resolve)) });
            alert();
        }, { once: true });
    )js"_string);
    VERIFY(Test::spin_until([&] { return traversable.active_document_url().fragment() == "2"sv; }));
    // The page can only intercept a traversal from the browser's UI after a user activation.
    click(*view);
    VERIFY(title_is("activated"sv));

    size_t alert_count = 0;
    view->on_request_alert = [&](auto const&, auto const&) { ++alert_count; };
    size_t prompt_count = 0;
    view->on_request_before_unload = [&](auto const&, auto on_complete) {
        ++prompt_count;
        on_complete(false);
    };

    // The alert keeps the page from replying until the second traversal, which beforeunload cancels, has taken over.
    view->traverse_the_history_by_delta(-1);
    VERIFY(Test::spin_until([&] { return alert_count == 1; }));
    view->traverse_the_history_by_delta(-1);
    view->alert_closed();
    EXPECT(Test::spin_until([&] { return prompt_count == 1; }));

    // The title changes after the page has asked to resume the first traversal.
    view->run_javascript("commit(); setTimeout(() => (document.title = 'committed'));"_string);
    EXPECT(title_is("committed"sv));
    bool reached_end_of_queue = false;
    traversable.append_history_queue_steps([&](auto promise) {
        reached_end_of_queue = true;
        promise->resolve({});
    });
    EXPECT(Test::spin_until([&] { return reached_end_of_queue; }));
    EXPECT_EQ(traversable.active_document_url().fragment(), "2"sv);

    view->on_title_change = nullptr;
    view->on_request_alert = nullptr;
    view->on_request_before_unload = nullptr;
    EXPECT(view->page().client().is_open());
}
