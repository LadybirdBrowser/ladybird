/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/LexicalPath.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionActions.h>
#include <LibWebView/ExtensionPopup.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionSidebar.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace {

class CommandApplication final : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(CommandApplication)

public:
    using Test::HeadlessApplication::HeadlessApplication;
    virtual bool ui_places_tabs_in_windows() const override { return true; }
    virtual Vector<String> browser_shortcuts() const override { return { "Ctrl+T"_string }; }
    virtual OwnPtr<WebView::ExtensionSidebar> create_extension_sidebar(WebView::ViewImplementation& tab, u64 window_id, String id) override
    {
        auto panel = Application::create_extension_sidebar(tab, window_id, move(id));
        if (panel)
            panel_id = panel->view().view_id();
        return panel;
    }
    u64 panel_id { 0 };
};

ErrorOr<void> wait_for_extension_page(WebView::ViewImplementation& view)
{
    auto weak_view = view.make_weak_ptr();
    Core::EventLoop::current().spin_until([&] {
        return !weak_view || (weak_view->url().scheme() == "moz-extension"sv && !weak_view->is_loading());
    });
    if (!weak_view)
        return Error::from_string_literal("The extension view closed before its page loaded");
    return {};
}

void enqueue_shortcut(WebView::ViewImplementation& view, Web::UIEvents::KeyCode key, bool repeat = false)
{
    for (auto type : { Web::KeyEvent::Type::KeyDown, Web::KeyEvent::Type::KeyUp }) {
        view.enqueue_input_event(Web::KeyEvent {
            .type = type,
            .key = key,
            .modifiers = Web::UIEvents::Mod_Alt | Web::UIEvents::Mod_Shift,
            .repeat = repeat,
        });
    }
}

bool press(WebView::ViewImplementation& view, Web::UIEvents::KeyCode key, bool repeat = false)
{
    bool released = false;
    bool unhandled_keydown = false;
    auto previous = move(view.on_finish_handling_key_event);
    view.on_finish_handling_key_event = [&](auto const& event) {
        if (event.type == Web::KeyEvent::Type::KeyDown)
            unhandled_keydown = true;
        if (event.type == Web::KeyEvent::Type::KeyUp)
            released = true;
    };
    enqueue_shortcut(view, key, repeat);
    Core::EventLoop::current().spin_until([&] { return released; });
    view.on_finish_handling_key_event = move(previous);
    return !unhandled_keydown;
}

}

TEST_CASE(extension_command_shortcuts_follow_the_keyboard_layout)
{
    using namespace Web::UIEvents;
    auto check = [](KeyModifier modifiers, KeyCode key, KeyCode physical_key, KeyCode unmodified_key, StringView expected) {
        for (auto base : { Key_Invalid, unmodified_key }) {
            Web::KeyEvent event {
                .type = Web::KeyEvent::Type::KeyDown,
                .key = key,
                .modifiers = modifiers,
                .physical_key = physical_key,
                .unmodified_key = base,
            };
            EXPECT_EQ(WebView::ExtensionActions::command_shortcut(event), expected);
        }
    };
    check(Mod_PlatformCtrl | Mod_Shift, Key_ExclamationPoint, Key_1, Key_1, "Ctrl+Shift+1"sv);
    check(Mod_PlatformCtrl | Mod_Shift, Key_LessThan, Key_Comma, Key_Comma, "Ctrl+Shift+Comma"sv);
    check(Mod_Alt | Mod_Shift, Key_GreaterThan, Key_Period, Key_Period, "Alt+Shift+Period"sv);
    check(Mod_PlatformCtrl, Key_Ampersand, Key_1, Key_Ampersand, "Ctrl+1"sv);
    check(Mod_PlatformCtrl | Mod_Shift, Key_1, Key_1, Key_Ampersand, "Ctrl+Shift+1"sv);
    check(Mod_PlatformCtrl, Key_A, Key_Q, Key_A, "Ctrl+A"sv);
    check(Mod_None, Key_F19, Key_Invalid, Key_F19, "F19"sv);
    check(Mod_Alt, Key_Comma, Key_M, Key_Comma, "Alt+Comma"sv);
    check(Mod_Alt | Mod_Shift, Key_Z, Key_Period, Key_Z, "Alt+Shift+Z"sv);
    check(Mod_Alt | Mod_Shift, Key_Period, Key_Comma, Key_Period, "Alt+Shift+Period"sv);
    check(Mod_Alt | Mod_Shift, Key_Colon, Key_Period, Key_Period, "Alt+Shift+Period"sv);
}

TEST_CASE(extension_commands_use_the_active_tab_and_check_private_access)
{
    Test::HeadlessTestEnvironment environment { "TestExtensionCommands"sv };
    auto app = TRY_OR_FAIL(environment.create_application<CommandApplication>());
    auto path = TRY_OR_FAIL(FileSystem::real_path("../LibWeb/Extensions/commands-popup"sv));
    auto extension = MUST(app->load_extension(path));
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto first = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto active = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto private_tab = WebView::HeadlessWebView::create(theme, { 800, 600 }, WebView::IsPrivate::Yes);
    VERIFY(WebView::ExtensionTabs::window_did_report({ .window_key = 42, .bounds = {}, .view_ids = { first->view_id(), active->view_id() }, .current_index = 1, .moved_view_id = {} }));
    VERIFY(WebView::ExtensionTabs::window_did_report({ .window_key = 43, .bounds = {}, .view_ids = { private_tab->view_id() }, .current_index = 0, .moved_view_id = {}, .is_private = true }));
    Core::EventLoop::current().spin_until([&] { return WebView::ExtensionTabs::window_id_of(*active).has_value() && WebView::ExtensionTabs::window_id_of(*private_tab).has_value(); });

    EXPECT(!press(*active, Web::UIEvents::Key_Z, true));
    EXPECT(press(*active, Web::UIEvents::Key_P, true));
    EXPECT(!app->extension_popup_of_tab(active->view_id()));
    press(*active, Web::UIEvents::Key_S);
    EXPECT(app->panel_id);
    if (app->panel_id) {
        app->extension_sidebar_opened(app->panel_id);
        auto panel = WebView::ViewImplementation::find_view_by_id(app->panel_id);
        VERIFY(panel.has_value());
        TRY_OR_FAIL(wait_for_extension_page(*panel));
        press(*panel, Web::UIEvents::Key_P);
        EXPECT(!app->extension_popup_of_tab(first->view_id()));
        auto* popup = app->extension_popup_of_tab(active->view_id());
        EXPECT(popup);
        if (popup) {
            TRY_OR_FAIL(wait_for_extension_page(popup->view()));
            press(popup->view(), Web::UIEvents::Key_S);
            EXPECT(!app->extension_sidebar_is_open(WebView::ExtensionTabs::window_id_of(*active).value(), extension->id()));
        }
    }
    EXPECT(!press(*private_tab, Web::UIEvents::Key_P, true));
    press(*private_tab, Web::UIEvents::Key_P);
    EXPECT(!app->extension_popup_of_tab(private_tab->view_id()));
    MUST(app->set_extension_private_browsing_allowed(extension->id(), true));
    press(*private_tab, Web::UIEvents::Key_P);
    auto* popup = app->extension_popup_of_tab(private_tab->view_id());
    EXPECT(popup);
    if (popup) {
        TRY_OR_FAIL(wait_for_extension_page(popup->view()));
        app->close_extension_popup(private_tab->view_id());
    }
}

TEST_CASE(extension_button_works_as_soon_as_the_window_of_a_new_tab_is_reported)
{
    Test::HeadlessTestEnvironment environment { "ExtensionButtonOfNewTab"sv };
    auto app = TRY_OR_FAIL(environment.create_application<CommandApplication>());
    auto path = TRY_OR_FAIL(FileSystem::real_path("../LibWeb/Extensions/commands-popup"sv));
    auto extension = MUST(app->load_extension(path));

    // The event loop doesn't run between these, as when the Hub handles the messages of the UI back to back.
    auto tab = Test::create_view();
    EXPECT(WebView::ExtensionTabs::window_did_report({ .window_key = 42, .bounds = {}, .view_ids = { tab->view_id() }, .current_index = 0, .moved_view_id = {} }));
    EXPECT(WebView::ExtensionTabs::window_id_of(*tab).has_value());
    EXPECT(!WebView::ExtensionActions::click(*tab, extension->id()).is_error());

    auto* popup = app->extension_popup_of_tab(tab->view_id());
    EXPECT(popup);
    if (popup) {
        TRY_OR_FAIL(wait_for_extension_page(popup->view()));
        app->close_extension_popup(tab->view_id());
    }
}

TEST_CASE(pending_shortcuts_finish_when_the_page_is_replaced)
{
    Test::HeadlessTestEnvironment environment { "PendingExtensionCommands"sv };
    auto app = TRY_OR_FAIL(environment.create_application<CommandApplication>());
    auto path = TRY_OR_FAIL(FileSystem::real_path("../LibWeb/Extensions/commands-popup"sv));
    auto extension = MUST(app->load_extension(path));
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto tab = WebView::HeadlessWebView::create(theme, { 800, 600 });
    VERIFY(WebView::ExtensionTabs::window_did_report({ .window_key = 42, .bounds = {}, .view_ids = { tab->view_id() }, .current_index = 0, .moved_view_id = {} }));
    Core::EventLoop::current().spin_until([&] { return WebView::ExtensionTabs::window_id_of(*tab).has_value(); });

    unsigned releases = 0;
    tab->on_finish_handling_key_event = [&](auto const& event) {
        EXPECT_EQ(event.type, Web::KeyEvent::Type::KeyUp);
        EXPECT_EQ(event.key, Web::UIEvents::Key_P);
        EXPECT(app->extension_popup_of_tab(tab->view_id()));
        ++releases;
    };
    bool mouse_finished = false;
    tab->on_finish_handling_mouse_event = [&](auto const&, auto result) {
        EXPECT_EQ(result, Web::EventResult::Dropped);
        mouse_finished = true;
    };
    bool drag_finished = false;
    tab->on_finish_handling_drag_event = [&](auto const&) { drag_finished = true; };

    enqueue_shortcut(*tab, Web::UIEvents::Key_P);
    tab->enqueue_input_event(Web::MouseEvent { .type = Web::MouseEvent::Type::MouseMove, .position = {}, .screen_position = {} });
    tab->enqueue_input_event(Web::DragEvent { .type = Web::DragEvent::Type::Drop, .position = {}, .screen_position = {}, .files = {}, .browser_data = {} });
    tab->page().close();

    bool timed_out = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(5), [&] { timed_out = true; });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return timed_out || (releases && mouse_finished); });
    EXPECT(!timed_out);
    EXPECT_EQ(releases, 1u);
    EXPECT(mouse_finished);
    EXPECT(!drag_finished);
    auto* popup = app->extension_popup_of_tab(tab->view_id());
    EXPECT(popup);
    if (popup) {
        EXPECT_EQ(popup->extension_id(), extension->id());
        TRY_OR_FAIL(wait_for_extension_page(popup->view()));
        app->close_extension_popup(tab->view_id());
    }
}

static void test_pending_command_after_document_replacement(WebView::IsPrivate is_private)
{
    Test::HeadlessTestEnvironment environment { "PendingCommandGrant"sv };
    auto app = TRY_OR_FAIL(environment.create_application<CommandApplication>());
    auto path = TRY_OR_FAIL(FileSystem::real_path("../LibWeb/Extensions/commands-popup"sv));
    auto extension = MUST(app->load_extension(path));
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto tab = WebView::HeadlessWebView::create(theme, { 800, 600 }, is_private);
    VERIFY(WebView::ExtensionTabs::window_did_report({ .window_key = 42, .bounds = {}, .view_ids = { tab->view_id() }, .current_index = 0, .moved_view_id = {}, .is_private = is_private == WebView::IsPrivate::Yes }));
    Core::EventLoop::current().spin_until([&] { return WebView::ExtensionTabs::window_id_of(*tab).has_value(); });

    auto original = tab->traversable().active_session_history_entry();
    auto document = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).document;
    document->set_host(tab->page());
    auto replacement = WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({}, document));
    replacement->url = URL::Parser::basic_parse("https://replacement.example/"sv).release_value();
    for (bool close_page : { false, true }) {
        bool browser_received_keydown = false;
        bool released = false;
        tab->on_finish_handling_key_event = [&](auto const& event) {
            if (event.type == Web::KeyEvent::Type::KeyDown)
                browser_received_keydown = true;
            if (event.type == Web::KeyEvent::Type::KeyUp)
                released = true;
        };
        enqueue_shortcut(*tab, Web::UIEvents::Key_P);
        if (close_page)
            tab->page().close();
        tab->traversable().set_active_session_history_entry(replacement);
        Core::EventLoop::current().spin_until([&] { return released; });
        EXPECT_EQ(browser_received_keydown, is_private == WebView::IsPrivate::Yes);
        EXPECT(!extension->may_inject_into(replacement->url, {}, false, tab->view_id()));
        EXPECT(!app->extension_popup_of_tab(tab->view_id()));
        tab->traversable().set_active_session_history_entry(original);
        tab->on_finish_handling_key_event = nullptr;
    }
}

TEST_CASE(pending_extension_commands_do_not_grant_access_to_a_replacement_document)
{
    test_pending_command_after_document_replacement(WebView::IsPrivate::No);
}

TEST_CASE(private_tab_keeps_browser_shortcut_after_document_replacement)
{
    test_pending_command_after_document_replacement(WebView::IsPrivate::Yes);
}

TEST_CASE(extension_defaults_yield_to_the_browser_but_updates_still_show)
{
    Test::HeadlessTestEnvironment environment { "TestExtensionShortcutConflicts"sv };
    auto app = TRY_OR_FAIL(environment.create_application<CommandApplication>());
    auto path = TRY_OR_FAIL(FileSystem::real_path("../LibWeb/Extensions/commands-popup"sv));
    auto extension = MUST(app->load_extension(path));
    auto& registry = app->extension_registry();
    auto shortcut = [&] {
        auto response = MUST(registry.command_request(extension->id(), "getAll"sv, "[]"sv));
        auto list = MUST(JsonValue::from_string(response.result));
        return list.as_array().at(2).as_object().get_string("shortcut"sv).value();
    };
    EXPECT(shortcut().is_empty());
    MUST(registry.command_request(extension->id(), "update"sv, R"([{"name":"browser","shortcut":"Ctrl+T"}])"sv));
    EXPECT_EQ(shortcut(), "Ctrl+T"sv);
    EXPECT(!registry.command_target("Ctrl+T"sv).has_value());
    auto shortcuts = registry.shortcuts();
    EXPECT(!shortcuts.normal.contains_slow("Ctrl+T"sv));
    EXPECT(shortcuts.normal.contains_slow("Alt+Shift+P"sv));
    EXPECT(shortcuts.private_windows.is_empty());
    MUST(app->set_extension_private_browsing_allowed(extension->id(), true));
    EXPECT(registry.shortcuts().private_windows.contains_slow("Alt+Shift+P"sv));
    MUST(registry.command_request(extension->id(), "reset"sv, R"(["browser"])"sv));
    EXPECT(shortcut().is_empty());
}

TEST_CASE(extension_popup_starts_in_the_process_of_its_extension)
{
    Test::HeadlessTestEnvironment environment { "TestExtensionPopupProcess"sv };
    auto app = TRY_OR_FAIL(environment.create_application<CommandApplication>());
    auto path = TRY_OR_FAIL(FileSystem::real_path("../LibWeb/Extensions/commands-popup"sv));
    auto extension = MUST(app->load_extension(path));
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto tab = WebView::HeadlessWebView::create(theme, { 800, 600 });
    VERIFY(WebView::ExtensionTabs::window_did_report({ .window_key = 42, .bounds = {}, .view_ids = { tab->view_id() }, .current_index = 0, .moved_view_id = {} }));
    Core::EventLoop::current().spin_until([&] { return WebView::ExtensionTabs::window_id_of(*tab).has_value(); });

    MUST(app->open_extension_sidebar(WebView::ExtensionTabs::window_id_of(*tab).value(), *extension));
    VERIFY(app->panel_id);
    auto process_of_extension = [&] { return WebView::WebContentClient::process_hosting_extension({ WebView::IsolationKey::Extension { extension->uuid() } }, WebView::Application::default_session()); };
    Core::EventLoop::current().spin_until([&] { return process_of_extension() != nullptr; });

    MUST(app->open_extension_popup(*tab, extension->id()));
    auto* popup = app->extension_popup_of_tab(tab->view_id());
    VERIFY(popup);
    EXPECT_EQ(&popup->view().page().client(), process_of_extension().ptr());

    app->close_extension_popup(tab->view_id());
    app->close_extension_sidebar_view(app->panel_id);
}
