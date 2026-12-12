/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/LexicalPath.h>
#include <AK/String.h>
#include <LibCore/EventLoop.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibWebCommon/Clipboard/SystemClipboard.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebView/Application.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>

namespace {

// NB: Outside test mode, automation, and the internals object, a page reads the clipboard only for a paste shortcut
//     the UI process delivered to it.
class TestApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(TestApplication)

public:
    explicit TestApplication(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions&, WebView::WebContentOptions&) override
    {
        browser_options.headless_mode = WebView::HeadlessMode::Test;
        browser_options.disable_sql_database = WebView::DisableSQLDatabase::Yes;
    }
};

void press(WebView::ViewImplementation& view, Web::UIEvents::KeyCode key, Web::UIEvents::KeyModifier modifiers)
{
    for (auto type : { Web::KeyEvent::Type::KeyDown, Web::KeyEvent::Type::KeyUp }) {
        view.enqueue_input_event(Web::KeyEvent {
            .type = type,
            .key = key,
            .modifiers = modifiers,
            .code_point = 0,
            .browser_data = nullptr,
        });
    }
}

}

TEST_CASE(paste_shortcuts)
{
    Test::HeadlessTestEnvironment environment { "TestPasteShortcuts"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });

    size_t loads_finished = 0;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };
    String title;
    view->on_title_change = [&](auto const& new_title) { title = new_title.to_utf8(); };

    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 1; });

    // NB: Autofocus focuses the textarea at a later rendering update, so the page says when it has the focus.
    view->load_html("<!DOCTYPE html>"
                    "<textarea autofocus onfocus=\"document.title = 'focused'\" oninput=\"document.title = this.value\"></textarea>"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 2 && title == "focused"sv; });

    auto paste_with = [&](Web::UIEvents::KeyCode key, Web::UIEvents::KeyModifier modifiers, StringView text, StringView expected_title) {
        app->insert_clipboard_item({ { { "text/plain"_string, ByteString { text } } } });
        press(*view, key, modifiers);
        Core::EventLoop::current().spin_until([&]() { return title == expected_title; });
    };

    paste_with(Web::UIEvents::KeyCode::Key_V, Web::UIEvents::Mod_PlatformCtrl, "a"sv, "a"sv);
    outln("the platform's paste shortcut pastes");

    paste_with(Web::UIEvents::KeyCode::Key_Insert, Web::UIEvents::Mod_Shift, "b"sv, "ab"sv);
    outln("Shift+Insert pastes");

    paste_with(Web::UIEvents::KeyCode::Key_Paste, Web::UIEvents::Mod_None, "c"sv, "abc"sv);
    outln("the Paste key pastes");
}
