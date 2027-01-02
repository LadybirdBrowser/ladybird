/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/Utf16String.h>
#include <LibTest/TestCase.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/UIEvents/MouseButton.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace {

constexpr auto page_that_tells_when_it_goes = R"HTML(<!DOCTYPE html><title>first</title><script>
    onpagehide = () => document.title = "leaving";
</script>)HTML"sv;

constexpr auto page_that_shows_its_keys = R"HTML(<!DOCTYPE html><script>
    addEventListener("keydown", event => document.title += ` ${event.key}`);
    document.title = "second";
</script>)HTML"sv;

Web::KeyEvent key_event(Web::KeyEvent::Type type, Web::UIEvents::KeyCode key, u32 code_point)
{
    return Web::KeyEvent { .type = type, .key = key, .code_point = code_point };
}

void press(WebView::ViewImplementation& view, Web::UIEvents::KeyCode key, u32 code_point)
{
    view.enqueue_input_event(key_event(Web::KeyEvent::Type::KeyDown, key, code_point));
    view.enqueue_input_event(key_event(Web::KeyEvent::Type::KeyUp, key, code_point));
}

}

TEST_CASE(keys_during_navigation)
{
    Test::HeadlessTestEnvironment environment { "TestKeyEventDocuments"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    Test::PageServer server { [](StringView path) {
        return Test::PageResponse { .body = path == "/first"sv ? page_that_tells_when_it_goes : page_that_shows_its_keys };
    } };
    auto view = Test::create_view();
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    view->load_from_browser_ui(server.url("127.0.0.1"sv, "/first"sv));
    VERIFY(Test::spin_until([&] { return title == "first"sv; }));

    size_t returned_keys = 0;
    size_t returned_keys_of_first_document = 0;
    auto first_document = view->traversable().active_document().id();
    view->on_finish_handling_key_event = [&](auto const& event) {
        ++returned_keys;
        if (event.document_id == first_document)
            ++returned_keys_of_first_document;
    };
    bool pressed = false;
    view->on_title_change = [&](Utf16String const& new_title) {
        title = new_title;
        if (new_title != "leaving"sv)
            return;
        VERIFY(view->traversable().active_document().id() == first_document);
        press(*view, Web::UIEvents::Key_X, 'x');
        pressed = true;
    };
    view->load_from_browser_ui(server.url("127.0.0.1"sv, "/second"sv));
    EXPECT(Test::spin_until([&] { return returned_keys == 2 && title == "second"sv; }));
    EXPECT(pressed);
    EXPECT_EQ(returned_keys_of_first_document, 2u);

    press(*view, Web::UIEvents::Key_Y, 'y');
    EXPECT(Test::spin_until([&] { return title.ends_with("y"sv); }));
    EXPECT_EQ(title, "second y"sv);
}

TEST_CASE(key_in_frame_whose_process_prepares_the_next_document)
{
    Test::HeadlessTestEnvironment environment { "TestKeyEventDocuments"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    ByteString parent;
    ByteString frame;
    bool frame_got_key = false;
    Test::PageServer server { [&](StringView path) {
        if (path == "/parent"sv)
            return Test::PageResponse { .body = parent };
        if (path == "/frame"sv)
            return Test::PageResponse { .body = frame };
        if (path == "/nested"sv) {
            return Test::PageResponse { .body = R"HTML(<script>onpagehide = () => {
                const request = new XMLHttpRequest();
                request.open("GET", "/unloading", false);
                request.send();
            };</script>)HTML"sv };
        }
        if (path == "/unloading"sv)
            return Test::PageResponse { .hold = true };
        if (path == "/key"sv)
            frame_got_key = true;
        return Test::PageResponse { .body = page_that_shows_its_keys };
    } };
    parent = ByteString::formatted(R"HTML(<!DOCTYPE html><title>parent</title>
        <iframe src="{}" style="position: fixed; inset: 0; border: 0"></iframe>)HTML",
        server.url("localhost"sv, "/frame"sv));
    frame = ByteString::formatted(R"HTML(<!DOCTYPE html><script>onkeydown = () => fetch("/key");</script>
        <iframe hidden src="{}"></iframe>)HTML",
        server.url("site.localhost"sv, "/nested"sv));
    auto view = Test::create_view();
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    view->load_from_browser_ui(server.url("127.0.0.1"sv, "/parent"sv));
    VERIFY(Test::spin_until([&] { return title == "parent"sv && !view->is_loading(); }));

    auto& traversable = view->traversable();
    VERIFY(traversable.children().size() == 1);
    RefPtr frame_page = traversable.page_hosting(*traversable.children().first());
    VERIFY(frame_page && &frame_page->client() != &view->page().client());
    for (auto type : { Web::MouseEvent::Type::MouseDown, Web::MouseEvent::Type::MouseUp }) {
        view->enqueue_input_event(Web::MouseEvent {
            .type = type,
            .position = { 10, 10 },
            .screen_position = { 10, 10 },
            .button = Web::UIEvents::MouseButton::Primary,
            .buttons = type == Web::MouseEvent::Type::MouseDown ? Web::UIEvents::MouseButton::Primary : Web::UIEvents::MouseButton::None,
            .click_count = 1,
        });
    }
    VERIFY(Test::spin_until([&] { return traversable.focused_navigable_host() == frame_page; }));

    // The frame keeps its document until the one nested in it has unloaded.
    auto parent_document = traversable.active_document().id();
    view->run_javascript(MUST(String::formatted("location = '{}'", server.url("localhost"sv, "/second"sv))));
    VERIFY(Test::spin_until([&] { return server.holds_a_response(); }));
    auto next_document = traversable.document_to_commit();
    VERIFY(next_document && next_document->host() == frame_page);
    VERIFY(traversable.active_document().id() == parent_document);
    press(*view, Web::UIEvents::Key_X, 'x');
    EXPECT(Test::spin_until([&] { return frame_got_key; }));
    server.send_held_responses();
    EXPECT(Test::spin_until([&] { return title == "second"sv; }));
}

TEST_CASE(key_with_document_id)
{
    Test::HeadlessTestEnvironment environment { "TestKeyEventDocuments"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    Test::PageServer server { [](StringView) { return Test::PageResponse { .body = page_that_shows_its_keys }; } };
    auto view = Test::create_view();
    auto id_of_initial_document = view->traversable().active_document().id();
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    view->load_from_browser_ui(server.url("127.0.0.1"sv, "/"sv));
    VERIFY(Test::spin_until([&] { return title == "second"sv; }));
    VERIFY(view->traversable().active_document().id() != id_of_initial_document);

    auto send_key = [&](u64 dispatch_id, Web::UIEvents::KeyCode key, u32 code_point, Optional<Web::HTML::CrossProcessId> document_id) {
        auto event = key_event(Web::KeyEvent::Type::KeyDown, key, code_point);
        event.id = NumericLimits<u64>::max() - dispatch_id;
        event.document_id = document_id;
        view->page().async_key_event(move(event), dispatch_id, false);
    };
    send_key(1, Web::UIEvents::Key_X, 'x', id_of_initial_document);
    send_key(2, Web::UIEvents::Key_Z, 'z', {});
    send_key(3, Web::UIEvents::Key_Y, 'y', view->traversable().active_document().id());
    EXPECT(Test::spin_until([&] { return title.ends_with("y"sv); }));
    EXPECT_EQ(title, "second y"sv);
}

TEST_CASE(commands_for_document)
{
    Test::HeadlessTestEnvironment environment { "TestKeyEventDocuments"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    size_t loads = 0;
    ByteString page;
    Test::PageServer server { [&](StringView path) {
        if (path == "/page"sv)
            ++loads;
        page = ByteString::formatted(R"HTML(<!DOCTYPE html><title>page {}</title><script>
            document.onselectionchange = () => document.title = `selected ${{getSelection()}}`;
        </script>text)HTML",
            loads);
        return Test::PageResponse { .body = page };
    } };
    auto view = Test::create_view();
    auto id_of_initial_document = view->traversable().active_document().id();
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    view->load_from_browser_ui(server.url("127.0.0.1"sv, "/page"sv));
    VERIFY(Test::spin_until([&] { return title == "page 1"sv && !view->is_loading(); }));

    view->run_command_for_document(id_of_initial_document, WebView::DocumentCommand::SelectAll);
    view->run_command_for_document(id_of_initial_document, WebView::DocumentCommand::Reload);
    view->run_command_for_document(id_of_initial_document, WebView::DocumentCommand::ZoomIn);
    view->page().async_select_all(id_of_initial_document);
    EXPECT(!view->is_loading());
    EXPECT_EQ(view->zoom_level(), 1.0);
    Test::spin_until([&] { return title != "page 1"sv; }, AK::Duration::from_milliseconds(300));
    EXPECT_EQ(title, "page 1"sv);

    auto id_of_document = view->traversable().active_document().id();
    view->run_command_for_document(id_of_document, WebView::DocumentCommand::SelectAll);
    EXPECT(Test::spin_until([&] { return title == "selected text"sv; }));
    view->run_command_for_document(id_of_document, WebView::DocumentCommand::ZoomIn);
    EXPECT(view->zoom_level() > 1.0);
    view->run_command_for_document(id_of_document, WebView::DocumentCommand::ResetZoom);
    EXPECT_EQ(view->zoom_level(), 1.0);
    view->run_command_for_document(id_of_document, WebView::DocumentCommand::Reload);
    EXPECT(Test::spin_until([&] { return title == "page 2"sv && !view->is_loading(); }));
    EXPECT_EQ(loads, 2u);
}

TEST_CASE(key_sent_while_reconnecting_to_the_compositor)
{
    Test::HeadlessTestEnvironment environment { "TestKeyEventDocuments"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { [](StringView) {
        return Test::PageResponse { .body = page_that_shows_its_keys };
    } };
    auto view = Test::create_view();
    view->load_from_browser_ui(server.url("127.0.0.1"sv, "/"sv));
    VERIFY(Test::spin_until([application = app.ptr(), view = view.ptr()] { return application->has_compositor_process() && view->title() == "second"sv; }));

    app->reconnect_after_compositor_connection_loss(view->page().client());
    press(*view, Web::UIEvents::Key_X, 'x');
    EXPECT(Test::spin_until([view = view.ptr()] { return view->title() == "second x"sv; }));
}
