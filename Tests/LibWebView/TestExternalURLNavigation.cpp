/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/LexicalPath.h>
#include <LibCore/EventLoop.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/UIEvents/MouseButton.h>
#include <LibWebCommon/WebView/ConsoleOutput.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentPage.h>

namespace {

class TestApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(TestApplication)

public:
    using Test::HeadlessApplication::HeadlessApplication;

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions&, WebView::WebContentOptions& web_content_options) override
    {
        browser_options.headless_mode.clear();
        browser_options.disable_sql_database = WebView::DisableSQLDatabase::Yes;
        web_content_options.is_test_mode = WebView::IsTestMode::Yes;
    }

    virtual void display_error_dialog(StringView message) const override { dialogs.append(MUST(String::from_utf8(message))); }

    virtual void resolve_external_url_handler(URL::URL const& url, WebView::ExternalURLHandlerCallback callback) const override
    {
        requested_urls.append(url.serialize());
        callback(nullptr);
    }

    mutable Vector<String> requested_urls;
    mutable Vector<String> dialogs;
};

}

TEST_CASE(only_browser_ui_shows_a_dialog_for_an_unhandled_scheme)
{
    Test::HeadlessTestEnvironment environment { "TestExternalURLNavigation"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });
    IGNORE_USE_IN_ESCAPING_LAMBDA size_t loads_finished = 0;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };
    Core::EventLoop::current().spin_until([&] { return loads_finished >= 1; });
    view->load_html(R"(<!DOCTYPE html>
        <a style="position:fixed;inset:0" href="xyzzy:secret?token=abc">link</a>
        <iframe style="position:fixed;top:0;left:0" sandbox="allow-top-navigation-to-custom-protocols"
            srcdoc='<a style="position:fixed;inset:0" href="void:;">link</a>'></iframe>
    )"sv);
    Core::EventLoop::current().spin_until([&] { return loads_finished >= 2; });
    view->on_load_finish = nullptr;
    auto document_id = view->traversable().active_document().id();

    view->on_request_external_url_confirmation = [](auto const&, auto const&, auto const&, auto) { VERIFY_NOT_REACHED(); };
    IGNORE_USE_IN_ESCAPING_LAMBDA bool warned_for_frame = false;
    IGNORE_USE_IN_ESCAPING_LAMBDA bool warned_for_top = false;
    view->on_console_message = [&](WebView::ConsoleOutput output) {
        auto const* log = output.output.get_pointer<WebView::ConsoleLog>();
        if (log && log->level == WebView::ConsoleLogLevel::Warn && log->arguments.size() == 1 && log->arguments[0].is_string()) {
            auto const& message = log->arguments[0].as_string();
            warned_for_frame |= message.contains("void:"sv);
            if (message.contains("xyzzy:"sv)) {
                warned_for_top = true;
                EXPECT_EQ(message, "No application is registered to open xyzzy: URLs"sv);
            }
        }
    };
    view->start_sending_console_output(true, false);
    auto click = [&](Web::DevicePixelPoint position) {
        for (auto type : { Web::MouseEvent::Type::MouseDown, Web::MouseEvent::Type::MouseUp }) {
            view->enqueue_input_event(Web::MouseEvent {
                .type = type,
                .position = position,
                .screen_position = position,
                .button = Web::UIEvents::MouseButton::Primary,
                .buttons = type == Web::MouseEvent::Type::MouseDown ? Web::UIEvents::MouseButton::Primary : Web::UIEvents::MouseButton::None,
                .click_count = 1,
                .browser_data = nullptr,
            });
        }
    };
    click({ 100, 100 });
    Core::EventLoop::current().spin_until([&] { return !app->requested_urls.is_empty(); });
    EXPECT_EQ(app->requested_urls.first(), "void:;"sv);
    click({ 400, 300 });
    Core::EventLoop::current().spin_until([&] { return warned_for_top || !app->dialogs.is_empty(); });
    view->on_console_message = nullptr;
    EXPECT(!warned_for_frame);
    EXPECT(warned_for_top);
    EXPECT(app->dialogs.is_empty());
    EXPECT_EQ(view->traversable().active_document().id(), document_id);

    app->dialogs.clear();
    auto external_url = URL::Parser::basic_parse("void:;"sv).release_value();
    auto const& settings = view->traversable().active_document().relevant_global_object().relevant_settings_object();
    auto fetch_client = settings.serialize({
        .id = settings.id(),
        .api_base_url = URL::about_blank(),
        .policy_container = {},
        .cross_origin_isolated_capability = Web::HTML::CanUseCrossOriginIsolatedAPIs::No,
        .agent_cluster_id = {},
        .time_origin = 0,
        .global = Web::HTML::HostedEnvironmentSettings::Window { .document_url = URL::about_blank() },
    });
    auto source = WebView::WebContentPage::source_of_navigation(view->traversable(), view->page(), fetch_client);
    VERIFY(source.has_value());
    view->open_navigation_in_new_tab({ view->traversable().prepare_navigation(external_url), source.release_value(), {} }, Web::HTML::ActivateTab::Yes);
    EXPECT_EQ(app->dialogs.size(), 1u);
    if (!app->dialogs.is_empty())
        EXPECT_EQ(app->dialogs.first(), "No application is registered to open void:;"sv);
}
