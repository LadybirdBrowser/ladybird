/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/LexicalPath.h>
#include <LibCore/Timer.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>

static bool spin_until(Function<bool()> condition)
{
    bool timed_out = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(10), [&] { timed_out = true; });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return timed_out || condition(); });
    return condition();
}

static void click(WebView::ViewImplementation& view)
{
    for (auto type : { Web::MouseEvent::Type::MouseDown, Web::MouseEvent::Type::MouseUp }) {
        view.enqueue_input_event(Web::MouseEvent {
            .type = type,
            .position = { 300, 300 },
            .screen_position = { 300, 300 },
            .button = Web::UIEvents::MouseButton::Primary,
            .buttons = type == Web::MouseEvent::Type::MouseDown ? Web::UIEvents::MouseButton::Primary : Web::UIEvents::MouseButton::None,
            .click_count = 1,
            .browser_data = nullptr,
        });
    }
}

TEST_CASE(a_late_answer_does_not_reach_the_next_picker)
{
    Test::HeadlessTestEnvironment environment { "TestPickers"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    for (auto type : { "color"sv, "file"sv }) {
        auto frame = MUST(String::formatted(R"HTML(<!doctype html>
            <input type="{}">
            <script>
                onclick = () => document.querySelector("input").showPicker();
                requestAnimationFrame(() => requestAnimationFrame(() => parent.postMessage("ready", "*")));
            </script>)HTML"sv,
            type));
        auto top = MUST(String::formatted(R"HTML(<!doctype html>
            <style>
                html {{ height: 100% }}
                body {{ margin: 0 }}
                iframe {{ border: 0; width: 100vw; height: 100vh }}
            </style>
            <iframe></iframe>
            <input type="{}">
            <script>
                const input = document.querySelector("input");
                input.oninput = () => document.title = input.files?.[0].name ?? input.value;
                onclick = () => input.showPicker();
                onmessage = () => document.title = "ready";
                document.querySelector("iframe").src = `http://127.0.0.1:${{location.port}}/frame`;
            </script>)HTML"sv,
            type));
        Test::PageServer server { [&](StringView path) { return Test::PageResponse { .body = path == "/frame"sv ? frame : top }; } };

        auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
        Vector<u64> pickers;
        bool withdrawn = false;
        view->on_request_color_picker = [&](u64 picker_id, auto) { pickers.append(picker_id); };
        view->on_request_file_picker = [&](u64 picker_id, auto const&, auto) { pickers.append(picker_id); };
        view->on_withdraw_color_picker = [&] { withdrawn = true; };
        view->on_withdraw_file_picker = [&] { withdrawn = true; };
        auto answer = [&](u64 picker_id, Color color, Utf16String file_name) {
            if (type == "color"sv)
                view->color_picker_update(picker_id, color, Web::HTML::ColorPickerUpdateState::Closed);
            else
                view->file_picker_closed(picker_id, { Web::HTML::SelectedFile { move(file_name), ByteBuffer {} } });
        };

        view->load_from_browser_ui(server.url("localhost"sv, "/"sv));
        VERIFY(spin_until([&] { return view->title() == "ready"sv; }));
        click(*view);
        VERIFY(spin_until([&] { return pickers.size() == 1; }));
        view->run_javascript("document.querySelector('iframe').remove()"_string);
        VERIFY(spin_until([&] { return withdrawn; }));
        click(*view);
        VERIFY(spin_until([&] { return pickers.size() == 2; }));

        answer(pickers[0], Color(255, 0, 0), "first.txt"_utf16);
        answer(pickers[1], Color(0, 0, 255), "next.txt"_utf16);
        EXPECT(spin_until([&] { return view->title() != "ready"sv; }));
        EXPECT_EQ(view->title(), type == "color"sv ? "#0000ff"sv : "next.txt"sv);
    }
}
