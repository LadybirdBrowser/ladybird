/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/LexicalPath.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionActions.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionSidebar.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>

namespace {

class TestApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(TestApplication)

public:
    explicit TestApplication(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }
};

class SidebarApplication final : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(SidebarApplication)

public:
    using Test::HeadlessApplication::HeadlessApplication;

    virtual bool ui_places_tabs_in_windows() const override { return true; }

    virtual OwnPtr<WebView::ExtensionSidebar> create_extension_sidebar(WebView::ViewImplementation& tab, u64 window_id, String id) override
    {
        auto panel = Application::create_extension_sidebar(tab, window_id, move(id));
        if (panel)
            panel_id = panel->view().view_id();
        return panel;
    }

    u64 panel_id { 0 };
};

}

TEST_CASE(a_tab_whose_process_cannot_be_launched_fails_to_open)
{
    Test::HeadlessTestEnvironment environment { "TestTabOpenFailure"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    // A private tab always launches a process of its own, rather than taking the spare one.
    app->clear_helper_executables_for_testing();
    WebView::set_helper_process_directory_for_testing("/nonexistent"sv);
    auto failed_view = WebView::HeadlessWebView::try_create(theme, { 800, 600 }, WebView::IsPrivate::Yes);
    WebView::set_helper_process_directory_for_testing({});
    EXPECT(failed_view.is_error());

    auto view = TRY_OR_FAIL(WebView::HeadlessWebView::try_create(theme, { 800, 600 }, WebView::IsPrivate::Yes));
    EXPECT(view->page().is_open());

    outln("PASS: a tab whose WebContent process cannot be launched fails to open, and the browser keeps running");
}

TEST_CASE(sidebar_waits_for_its_window_to_accept_the_view)
{
    Test::HeadlessTestEnvironment environment { "TestSidebarPlacement"sv };
    auto app = TRY_OR_FAIL(environment.create_application<SidebarApplication>());
    auto path = TRY_OR_FAIL(FileSystem::real_path("../LibWeb/Extensions/side-panel"sv));
    auto extension = MUST(app->load_extension(path));
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto tab = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto other = WebView::HeadlessWebView::create(theme, { 800, 600 });
    WebView::WindowReport window { .window_key = 42, .bounds = {}, .view_ids = { tab->view_id(), other->view_id() }, .current_index = 0, .moved_view_id = {} };
    VERIFY(WebView::ExtensionTabs::window_did_report(window));
    Core::EventLoop::current().spin_until([&] { return WebView::ExtensionTabs::window_id_of(*tab).has_value() && WebView::ExtensionTabs::window_id_of(*other).has_value(); });
    auto window_id = WebView::ExtensionTabs::window_id_of(*tab).value();
    EXPECT_EQ(WebView::ExtensionTabs::window_key_of(window_id).value(), 42u);
    MUST(app->open_extension_sidebar(window_id, *extension));
    VERIFY(app->panel_id);
    EXPECT(!app->extension_sidebar_is_open(window_id, extension->id()));
    EXPECT(!app->close_extension_sidebar_view(tab->view_id()));
    EXPECT(app->close_extension_sidebar_view(app->panel_id));
    EXPECT(!app->close_extension_sidebar_view(app->panel_id));
    EXPECT(!app->extension_sidebar_is_open(window_id, extension->id()));

    MUST(app->open_extension_sidebar(window_id, *extension));
    auto pending_id = app->panel_id;
    MUST(WebView::ExtensionActions::toggle_sidebar(*tab, extension->id()));
    app->extension_sidebar_opened(pending_id);
    EXPECT(!app->extension_sidebar_is_open(window_id, extension->id()));

    MUST(app->open_extension_sidebar(window_id, *extension));
    window.view_ids = { other->view_id() };
    VERIFY(WebView::ExtensionTabs::window_did_report(window));
    VERIFY(WebView::ExtensionTabs::window_did_report({ .window_key = 43, .bounds = {}, .view_ids = { tab->view_id() }, .current_index = 0, .moved_view_id = {} }));
    EXPECT(!app->extension_sidebar_is_open(window_id, extension->id()));
    EXPECT_EQ(WebView::ExtensionTabs::window_key_of(window_id).value(), 42u);
    auto target = WebView::ExtensionTabs::window_id_of(*tab).value();
    EXPECT_EQ(WebView::ExtensionTabs::window_key_of(target).value(), 43u);
    app->extension_sidebar_opened(app->panel_id);
    EXPECT(app->extension_sidebar_is_open(window_id, extension->id()));
    EXPECT(!app->extension_sidebar_is_open(target, extension->id()));
    app->close_extension_sidebar_view(app->panel_id);
}

TEST_CASE(switching_tabs_hides_a_panel_after_its_permission_is_removed)
{
    Test::HeadlessTestEnvironment environment { "TestSidebarPermission"sv };
    auto app = TRY_OR_FAIL(environment.create_application<SidebarApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto tab = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto other = WebView::HeadlessWebView::create(theme, { 800, 600 });
    WebView::WindowReport window { .window_key = 42, .bounds = {}, .view_ids = { tab->view_id(), other->view_id() }, .current_index = 0, .moved_view_id = {} };
    VERIFY(WebView::ExtensionTabs::window_did_report(window));
    Core::EventLoop::current().spin_until([&] { return WebView::ExtensionTabs::window_id_of(*tab).has_value() && WebView::ExtensionTabs::window_id_of(*other).has_value(); });
    auto window_id = WebView::ExtensionTabs::window_id_of(*tab).value();
    auto path = TRY_OR_FAIL(FileSystem::real_path("../LibWeb/Extensions/optional-action-panel"sv));
    auto extension = MUST(app->load_extension(path));
    auto permission = R"({"permissions":["sidePanel"],"origins":[]})"sv;
    auto& registry = app->extension_registry();
    TRY_OR_FAIL(registry.change_granted_permissions(*extension, permission, true));
    auto queued = WebView::HeadlessWebView::create(theme, { 800, 600 });
    window.view_ids.append(queued->view_id());
    VERIFY(WebView::ExtensionTabs::window_did_report(window));
    Core::EventLoop::current().spin_until([&] { return WebView::ExtensionTabs::window_id_of(*queued).has_value(); });
    VERIFY(extension->has_side_panel_registration(window_id, queued->view_id()));
    auto ids = WebView::ExtensionTabs::tab_ids_of(*extension);
    auto set_options = [&](StringView options) {
        auto answer = extension->handle_action_request("sidePanel"sv, "setOptions"sv, options, ids);
        VERIFY(!answer.is_error);
    };
    set_options(R"([{"path":"page.html?global"}])"sv);
    for (auto id : ids)
        set_options(MUST(String::formatted(R"([{{"tabId":{},"path":"page.html?{}"}}])", id, id)));
    MUST(app->open_extension_sidebar(window_id, *extension));
    auto panel_id = app->panel_id;
    app->extension_sidebar_opened(panel_id);
    VERIFY(app->extension_sidebar_is_open(window_id, extension->id()));
    MUST(app->open_extension_sidebar(window_id, *extension, queued->view_id()));
    VERIFY(app->panel_id == panel_id);
    VERIFY(app->remove_extension_permissions(*extension, MUST(String::from_utf8(permission))));
    VERIFY(!extension->has_sidebar());
    VERIFY(!extension->has_side_panel_registration(window_id, other->view_id()));

    window.current_index = 2;
    VERIFY(WebView::ExtensionTabs::window_did_report(window));
    EXPECT(!app->extension_sidebar_is_open(window_id, extension->id()));
    EXPECT_EQ(app->panel_id, panel_id);
    window.current_index = 1;
    VERIFY(WebView::ExtensionTabs::window_did_report(window));
    EXPECT(!app->extension_sidebar_is_open(window_id, extension->id()));
    EXPECT_EQ(app->panel_id, panel_id);
    window.current_index = 0;
    VERIFY(WebView::ExtensionTabs::window_did_report(window));
    EXPECT(app->extension_sidebar_is_open(window_id, extension->id()));
    EXPECT_EQ(app->panel_id, panel_id);
    app->close_extension_sidebar_view(panel_id);
}

TEST_CASE(sidebar_overrides_last_until_the_tab_closes)
{
    Test::HeadlessTestEnvironment environment { "TestSidebarOverrides"sv };
    auto app = TRY_OR_FAIL(environment.create_application<SidebarApplication>());
    auto path = TRY_OR_FAIL(FileSystem::real_path("../LibWeb/Extensions/sidebar-action"sv));
    auto extension = MUST(app->load_extension(path));
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    OwnPtr<WebView::HeadlessWebView> tab = WebView::HeadlessWebView::create(move(theme), { 800, 600 });
    auto id = tab->view_id();
    size_t loads = 0;
    tab->on_load_finish = [&](auto const&) { ++loads; };
    VERIFY(WebView::ExtensionTabs::window_did_report({ .window_key = 42, .bounds = {}, .view_ids = { id }, .current_index = 0, .moved_view_id = {} }));
    Core::EventLoop::current().spin_until([&] { return loads && WebView::ExtensionTabs::window_id_of(*tab).has_value(); });

    auto ids = WebView::ExtensionTabs::tab_ids_of(*extension);
    auto set = [&](StringView api, StringView function, StringView property) {
        auto arguments = MUST(String::formatted(R"([{{"tabId":{},{}}}])", id, property));
        VERIFY(!extension->handle_action_request(api, function, arguments, ids).is_error);
    };
    set("sidebarAction"sv, "setTitle"sv, R"("title":"Tab")"sv);
    set("sidebarAction"sv, "setPanel"sv, MUST(String::formatted(R"("panel":"{}panel.html?tab")", extension->base_url())));
    set("sidebarAction"sv, "setIcon"sv, R"("imageData":{"1":{"width":1,"height":1,"data":"ff0000ff"}})"sv);
    auto icon = extension->sidebar_state(id)->action.icon_serial;
    VERIFY(icon);
    auto check_sidebar = [&] {
        auto state = extension->sidebar_state(id).release_value();
        EXPECT_EQ(state.action.title, "Tab"sv);
        EXPECT_EQ(state.path, "/panel.html?tab"sv);
        EXPECT_EQ(state.action.icon_serial, icon);
    };

    set("action"sv, "setTitle"sv, R"("title":"Toolbar")"sv);
    EXPECT_EQ(extension->action_state(id)->title, "Toolbar"sv);
    tab->load_from_browser_ui(URL::Parser::basic_parse("data:text/html,page"sv).release_value());
    Core::EventLoop::current().spin_until([&] { return loads == 2; });
    check_sidebar();
    EXPECT_EQ(extension->action_state(id)->title, "Sidebar"sv);

    set("action"sv, "setTitle"sv, R"("title":"Toolbar")"sv);
    tab->run_javascript("location.hash = 'section'"_string);
    Core::EventLoop::current().spin_until([&] { return tab->url().fragment() == "section"sv; });
    check_sidebar();
    EXPECT_EQ(extension->action_state(id)->title, "Toolbar"sv);

    tab->reload();
    Core::EventLoop::current().spin_until([&] { return loads == 3; });
    check_sidebar();
    EXPECT_EQ(extension->action_state(id)->title, "Sidebar"sv);

    tab.clear();
    auto state = extension->sidebar_state(id).release_value();
    EXPECT_EQ(state.action.title, "Reading list"sv);
    EXPECT_EQ(state.path, "/panel.html?first"sv);
    EXPECT_EQ(state.action.icon_serial, 0u);
}
