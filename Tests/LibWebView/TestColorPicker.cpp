/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <LibTest/TestCase.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/WebContentPage.h>

namespace {

// NB: The page collects garbage through the internals object.
class TestApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(TestApplication)

public:
    explicit TestApplication(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions&, WebView::WebContentOptions& web_content_options) override
    {
        browser_options.headless_mode = WebView::HeadlessMode::Test;
        browser_options.disable_sql_database = WebView::DisableSQLDatabase::Yes;
        web_content_options.expose_internals_object = WebView::ExposeInternalsObject::Yes;
    }
};

constexpr auto TOP_PAGE = R"HTML(<!doctype html>
<style>body { margin: 0 } html { height: 100% } iframe { border: 0; width: 400px; height: 400px }</style>
<iframe src="/frame"></iframe>
<input id="next" type="color" oninput="document.title = this.value">
<script>
    onmessage = () => document.title = "ready";
    let frameInput;
    onclick = () => {
        frameInput = document.querySelector("iframe").contentWindow.input;
        document.querySelector("iframe").remove();
        // The frame's document is destroyed in a task of its own.
        setTimeout(() => next.showPicker(), 100);
    };
</script>)HTML"sv;

constexpr auto FRAME = R"HTML(<!doctype html>
<input type="color">
<script>
    window.input = document.querySelector("input");
    onclick = () => input.showPicker();
    requestAnimationFrame(() => requestAnimationFrame(() => parent.postMessage("ready", "*")));
</script>)HTML"sv;

void click(WebView::ViewImplementation& view, Web::DevicePixelPoint position)
{
    for (auto type : { Web::MouseEvent::Type::MouseDown, Web::MouseEvent::Type::MouseUp }) {
        view.enqueue_input_event(Web::MouseEvent {
            .type = type,
            .position = position,
            .screen_position = position,
            .button = Web::UIEvents::MouseButton::Primary,
            .buttons = type == Web::MouseEvent::Type::MouseDown ? Web::UIEvents::MouseButton::Primary : Web::UIEvents::MouseButton::None,
            .click_count = 1,
            .browser_data = nullptr,
        });
    }
}

}

TEST_CASE(a_late_color_does_not_reach_the_next_picker)
{
    Test::HeadlessTestEnvironment environment { "TestColorPicker"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { [](StringView path) { return Test::PageResponse { .body = path == "/frame"sv ? FRAME : TOP_PAGE }; } };

    for (auto view_already_passed_the_late_color_on : { false, true }) {
        auto view = Test::create_view();
        Vector<u64> pickers;
        view->on_request_color_picker = [&](u64 picker_id, auto) { pickers.append(picker_id); };
        view->load_from_browser_ui(server.url("localhost"sv, "/"sv));
        VERIFY(Test::spin_until([&] { return view->title() == "ready"sv; }));
        click(*view, { 200, 200 });
        VERIFY(Test::spin_until([&] { return pickers.size() == 1; }));

        click(*view, { 600, 500 });
        VERIFY(Test::spin_until([&] { return pickers.size() == 2; }));
        if (view_already_passed_the_late_color_on)
            view->page().async_color_picker_update(1, Color(255, 0, 0), Web::HTML::ColorPickerUpdateState::Closed);
        else
            view->color_picker_update(pickers[0], Color(255, 0, 0), Web::HTML::ColorPickerUpdateState::Closed);
        view->color_picker_update(pickers[1], Color(0, 0, 255), Web::HTML::ColorPickerUpdateState::Closed);
        EXPECT(Test::spin_until([&] { return view->title() != "ready"sv; }));
        EXPECT_EQ(view->title(), "#0000ff"sv);

        view->run_javascript("document.title = `open: ${frameInput.matches(':open')}`"_string);
        EXPECT(Test::spin_until([&] { return view->title().starts_with("open"sv); }));
        EXPECT_EQ(view->title(), "open: false"sv);
    }
}

TEST_CASE(a_color_picker_closes_with_its_frame_after_its_input_is_gone)
{
    Test::HeadlessTestEnvironment environment { "TestColorPickerOfCollectedInput"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    Test::PageServer server { [](StringView path) { return Test::PageResponse { .body = path == "/frame"sv ? FRAME : TOP_PAGE }; } };

    auto view = Test::create_view();
    bool shows_picker = false;
    view->on_request_color_picker = [&](u64, auto) { shows_picker = true; };
    view->on_withdraw_color_picker = [&] { shows_picker = false; };
    view->load_from_browser_ui(server.url("localhost"sv, "/"sv));
    VERIFY(Test::spin_until([&] { return view->title() == "ready"sv; }));
    click(*view, { 200, 200 });
    VERIFY(Test::spin_until([&] { return shows_picker; }));

    view->run_javascript(R"js(
        (() => {
            const frame = document.querySelector("iframe").contentWindow;
            const input = new WeakRef(frame.input);
            frame.input.remove();
            delete frame.input;
            const timer = setInterval(() => {
                internals.gc();
                if (input.deref())
                    return;
                clearInterval(timer);
                document.title = "collected";
            });
        })()
    )js"_string);
    EXPECT(Test::spin_until([&] { return view->title() == "collected"sv; }));
    EXPECT(shows_picker);
    view->run_javascript("document.querySelector('iframe').remove()"_string);
    EXPECT(Test::spin_until([&] { return !shows_picker; }));
}
