/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/LexicalPath.h>
#include <AK/String.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibWebCommon/HTML/SelectedFile.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/PermissionsPolicy/PermissionsPolicy.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/GamepadManager.h>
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

    // NB: Outside test mode, automation, and the internals object, a renderer cannot synthesize input, so the UI process
    //     honors only user activation from input it delivered.
    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions&, WebView::WebContentOptions&) override
    {
        browser_options.headless_mode = WebView::HeadlessMode::Test;
        browser_options.disable_sql_database = WebView::DisableSQLDatabase::Yes;
    }
};

// NB: The page reaches a world other than the main one through the internals object.
class TestApplicationWithInternals : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(TestApplicationWithInternals)

public:
    explicit TestApplicationWithInternals(Optional<ByteString> ladybird_binary_path)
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

size_t view_count()
{
    size_t count = 0;
    WebView::ViewImplementation::for_each_view([&](auto&) {
        ++count;
        return IterationDecision::Continue;
    });
    return count;
}

void click(WebView::ViewImplementation& view, Web::DevicePixelPoint position, Web::UIEvents::MouseButton button, Web::UIEvents::KeyModifier modifiers = Web::UIEvents::Mod_None)
{
    view.enqueue_input_event(Web::MouseEvent {
        .type = Web::MouseEvent::Type::MouseDown,
        .position = position,
        .screen_position = position,
        .button = button,
        .buttons = button,
        .modifiers = modifiers,
        .click_count = 1,
        .browser_data = nullptr,
    });
    view.enqueue_input_event(Web::MouseEvent {
        .type = Web::MouseEvent::Type::MouseUp,
        .position = position,
        .screen_position = position,
        .button = button,
        .modifiers = modifiers,
        .click_count = 1,
        .browser_data = nullptr,
    });
}

void start_using_gamepads(WebView::ViewImplementation& view)
{
    bool title_changed = false;
    view.on_title_change = [&](auto const&) { title_changed = true; };
    view.run_javascript("navigator.getGamepads(); document.title = 'Using gamepads';"_string);
    Core::EventLoop::current().spin_until([&] { return title_changed; });
    view.on_title_change = nullptr;
}

void press_gamepad_button(WebView::WebContentClient& client, Web::Gamepad::VirtualGamepad const& gamepad)
{
    auto& gamepad_manager = WebView::GamepadManager::the();
    gamepad_manager.set_virtual_gamepad_button(client, gamepad.handle, gamepad.buttons[0], true);
    gamepad_manager.set_virtual_gamepad_button(client, gamepad.handle, gamepad.buttons[0], false);
}

}

// Each key or mouse press the UI process delivers gives the page one popup, and one link opened in a new tab, even when
// presses queue up before the page handles the first. Consuming the activation of the press the page is handling leaves
// the presses queued behind it theirs, and a click that opens a popup still opens its link in a new tab.

TEST_CASE(user_activation)
{
    Test::HeadlessTestEnvironment environment { "TestUserActivation"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    VERIFY(app->blocks_pop_ups());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });

    size_t loads_finished = 0;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };

    // NB: The UI process counts the popups it lets the page open. The view creates no window for them.
    size_t popups_opened = 0;
    view->on_new_web_view = [&](auto, auto, auto&) {
        ++popups_opened;
        return String {};
    };

    // Wait out the initial about:blank load; navigating before it completes would drop the navigation.
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 1; });

    // A button over the left half of the viewport opens a popup per click, and a link filling the right half opens one
    // per middle-click too, before the browser opens the link in a new tab.
    view->load_html("<!DOCTYPE html>"
                    "<button onclick=\"window.open('about:blank')\" style=\"position:fixed;left:0;top:0;width:400px;height:600px\">Popup</button>"
                    "<a href=\"https://example.com/\" onauxclick=\"window.open('about:blank')\" style=\"position:fixed;left:400px;top:0;width:400px;height:600px\">Link</a>"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 2; });

    click(*view, { 200, 300 }, Web::UIEvents::MouseButton::Primary);
    click(*view, { 200, 300 }, Web::UIEvents::MouseButton::Primary);
    Core::EventLoop::current().spin_until([&]() { return popups_opened >= 2; });
    outln("two queued clicks open two popups");

    // NB: The headless view opens each new tab in a view of its own.
    auto views_before_links = view_count();
    click(*view, { 600, 300 }, Web::UIEvents::MouseButton::Middle);
    click(*view, { 600, 300 }, Web::UIEvents::MouseButton::Middle);
    Core::EventLoop::current().spin_until([&]() { return view_count() >= views_before_links + 2 && popups_opened >= 4; });
    outln("two queued middle-clicks open two popups and two tabs");

    VERIFY(popups_opened == 4);

    // A gamepad user gesture gives activation too, to a page with the user's attention.
    auto gamepad_view = WebView::HeadlessWebView::create(TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string())), { 800, 600 });
    auto& gamepad_page = gamepad_view->page();
    gamepad_view->set_system_visibility_state(Web::HTML::VisibilityState::Visible);
    gamepad_view->set_has_system_focus(true);
    start_using_gamepads(*gamepad_view);
    auto gamepad = WebView::GamepadManager::the().create_virtual_gamepad(gamepad_page.client()).release_value();
    (void)WebView::GamepadManager::the().pump_gamepad_events(gamepad_page.client());
    VERIFY(!gamepad_page.has_transient_user_activation());

    press_gamepad_button(gamepad_page.client(), gamepad);
    VERIFY(gamepad_page.has_transient_user_activation());
    outln("a gamepad user gesture gives activation");

    VERIFY(gamepad_page.consume_transient_user_activation());
    gamepad_view->set_has_system_focus(false);
    press_gamepad_button(gamepad_page.client(), gamepad);
    VERIFY(!gamepad_page.has_transient_user_activation());
    outln("a gamepad user gesture without the user's attention gives none");

    // Only a document allowed to use gamepads starts the activation of a gesture, in a process that has the gamepad.
    gamepad_view->set_has_system_focus(true);
    auto& gamepad_document = gamepad_view->traversable().active_document();
    auto permissions_policy = gamepad_document.permissions_policy();
    auto permissions_policy_without_gamepads = permissions_policy;
    permissions_policy_without_gamepads.inherited_policy[to_underlying(Web::PermissionsPolicy::PolicyControlledFeature::Gamepad)] = Web::PermissionsPolicy::FeatureValue::Disabled;
    gamepad_document.set_permissions_policy(move(permissions_policy_without_gamepads));
    (void)gamepad_page.consume_transient_user_activation();
    press_gamepad_button(gamepad_page.client(), gamepad);
    VERIFY(!gamepad_page.has_transient_user_activation());
    outln("a gamepad user gesture for a document not allowed to use gamepads gives none");

    gamepad_document.set_permissions_policy(move(permissions_policy));
    press_gamepad_button(gamepad_page.client(), gamepad);
    VERIFY(gamepad_page.has_transient_user_activation());
    outln("a gamepad user gesture for a document allowed to use gamepads again gives activation");
}

TEST_CASE(modified_click_background_tab)
{
    Test::HeadlessTestEnvironment environment { "TestUserActivationBackgroundTab"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplicationWithInternals>());
    VERIFY(app->blocks_pop_ups());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto view = WebView::HeadlessWebView::create(TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string())), { 800, 600 });

    size_t loads_finished = 0;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };

    // NB: The UI process tells the view whether to show each popup the page opens. The view creates no window for them.
    Vector<Web::HTML::ActivateTab> popup_activate_tabs;
    view->on_new_web_view = [&](auto activate_tab, auto, auto&) {
        popup_activate_tabs.append(activate_tab);
        return String {};
    };

    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 1; });

    // A click that script dispatches on a link with the platform's key for a new tab held opens the link in a background
    // tab, as the user's own click does, only if script of a world other than the main one dispatches it, or the page
    // handles such a click of the user. Otherwise, as with Shift held too or for a link with target="_blank", the tab
    // opens in the foreground.
    view->load_html("<!DOCTYPE html>"
                    "<a id=\"link\" href=\"https://example.com/\"></a><a id=\"blank\" href=\"https://example.com/\" target=\"_blank\"></a>"
                    "<script>function modifiedClick(link, shiftKey) { const mac = /mac/i.test(navigator.platform); link.dispatchEvent(new MouseEvent('click', { ctrlKey: !mac, metaKey: mac, shiftKey })); }</script>"
                    "<button onclick=\"modifiedClick(link, false)\" style=\"position:fixed;left:0;top:0;width:160px;height:600px\"></button>"
                    "<button onclick=\"internals.evaluateInWorld('other', `(${modifiedClick})(document.getElementById('link'), false)`)\" style=\"position:fixed;left:160px;top:0;width:160px;height:600px\"></button>"
                    "<button onclick=\"modifiedClick(link, true)\" style=\"position:fixed;left:320px;top:0;width:160px;height:600px\"></button>"
                    "<button onclick=\"blank.click()\" style=\"position:fixed;left:480px;top:0;width:160px;height:600px\"></button>"
                    "<button onclick=\"modifiedClick(link, false)\" style=\"position:fixed;left:640px;top:0;width:160px;height:600px\"></button>"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 2; });

    click(*view, { 80, 300 }, Web::UIEvents::MouseButton::Primary);
    click(*view, { 240, 300 }, Web::UIEvents::MouseButton::Primary);
    click(*view, { 400, 300 }, Web::UIEvents::MouseButton::Primary);
    click(*view, { 560, 300 }, Web::UIEvents::MouseButton::Primary);
    click(*view, { 720, 300 }, Web::UIEvents::MouseButton::Primary, Web::UIEvents::Mod_PlatformCtrl);
    Core::EventLoop::current().spin_until([&]() { return popup_activate_tabs.size() >= 5; });
    VERIFY(popup_activate_tabs[0] == Web::HTML::ActivateTab::Yes);
    VERIFY(popup_activate_tabs[1] == Web::HTML::ActivateTab::No);
    VERIFY(popup_activate_tabs[2] == Web::HTML::ActivateTab::Yes);
    VERIFY(popup_activate_tabs[3] == Web::HTML::ActivateTab::Yes);
    VERIFY(popup_activate_tabs[4] == Web::HTML::ActivateTab::No);
    outln("a script's modified click opens a background tab only from another world or for such a click of the user");
}

TEST_CASE(file_picker_without_a_handler_cancels_and_can_open_again)
{
    Test::HeadlessTestEnvironment environment { "TestFilePicker"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });
    size_t loads = 0;
    view->on_load_finish = [&](auto const&) { ++loads; };
    Core::EventLoop::current().spin_until([&] { return loads >= 1; });
    view->load_html(R"HTML(<!doctype html>
        <input type="file" style="position:fixed;inset:0;width:100%;height:100%"
            oncancel="document.title = 'canceled'" onchange="document.title = this.files[0].name">
    )HTML"sv);
    Core::EventLoop::current().spin_until([&] { return loads >= 2; });

    Utf16String title;
    view->on_title_change = [&](auto const& new_title) { title = new_title; };
    bool timed_out = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(10), [&] { timed_out = true; });
    timer->start();
    click(*view, { 20, 20 }, Web::UIEvents::MouseButton::Primary);
    Core::EventLoop::current().spin_until([&] { return title == "canceled"_utf16 || timed_out; });
    EXPECT_EQ(title, "canceled"_utf16);
    if (timed_out)
        return;

    view->on_request_file_picker = [&](auto const&, auto) {
        view->file_picker_closed({ Web::HTML::SelectedFile { "picked.json"_utf16, ByteBuffer {} } });
    };
    click(*view, { 20, 20 }, Web::UIEvents::MouseButton::Primary);
    Core::EventLoop::current().spin_until([&] { return title == "picked.json"_utf16 || timed_out; });
    EXPECT_EQ(title, "picked.json"_utf16);
}

TEST_CASE(extension_click_activation_lasts_until_delivery_finishes)
{
    Test::HeadlessTestEnvironment environment { "TestExtensionClick"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });
    size_t loads = 0;
    view->on_load_finish = [&](auto const&) { ++loads; };
    Core::EventLoop::current().spin_until([&] { return loads == 1; });
    auto& page = view->page();
    auto document = view->traversable().active_document().id();
    Web::HTML::CrossProcessId other { .namespace_id = 0xfeed0000, .local_id = 1 };
    EXPECT(!page.has_extension_user_activation(document));
    EXPECT(!page.consume_extension_user_activation(document));
    auto click = make_ref_counted<WebView::WebContentPage::ExtensionClick>(1, MonotonicTime::now() - AK::Duration::from_seconds(6));
    page.note_extension_click(document, click);
    EXPECT(page.has_extension_user_activation(document));
    EXPECT(!page.has_extension_user_activation(other));
    EXPECT(!page.consume_extension_user_activation(other));
    page.note_extension_click(other, click);
    EXPECT(page.consume_extension_user_activation(document));
    EXPECT(!page.consume_extension_user_activation(document));
    EXPECT(!page.consume_extension_user_activation(other));
    auto& client = static_cast<WebContentClientPageStub&>(page);
    page.note_extension_click(document, make_ref_counted<WebView::WebContentPage::ExtensionClick>(2));
    client.did_reply_to_extension_event(document, {}, 1, true, false, {}, {});
    EXPECT(page.has_extension_user_activation(document));
    client.did_reply_to_extension_event(document, {}, 2, true, false, {}, {});
    EXPECT(!page.has_extension_user_activation(document));
    EXPECT(!page.has_transient_user_activation());
    page.give_user_activation();
    page.note_extension_click(document, make_ref_counted<WebView::WebContentPage::ExtensionClick>(3));
    EXPECT(page.consume_extension_user_activation(document));
    EXPECT(!page.has_transient_user_activation());
    EXPECT(!page.consume_extension_user_activation(document));
}

TEST_CASE(extension_click_activation_expires_and_ends_on_navigation)
{
    Test::HeadlessTestEnvironment environment { "TestExtensionClickExpiry"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });
    size_t loads = 0;
    view->on_load_finish = [&](auto const&) { ++loads; };
    Core::EventLoop::current().spin_until([&] { return loads == 1; });
    auto& page = view->page();
    auto document = view->traversable().active_document().id();
    page.note_extension_click(document, make_ref_counted<WebView::WebContentPage::ExtensionClick>(1, MonotonicTime::now() - AK::Duration::from_seconds(30)));
    EXPECT(!page.consume_extension_user_activation(document));
    EXPECT(!page.has_extension_user_activation(document));
    page.note_extension_click(document, make_ref_counted<WebView::WebContentPage::ExtensionClick>(2));
    EXPECT(page.has_extension_user_activation(document));
    view->load_html("<!doctype html><title>Next document</title>"sv);
    Core::EventLoop::current().spin_until([&] { return loads >= 2; });
    EXPECT(&page == &view->page());
    EXPECT(document != view->traversable().active_document().id());
    EXPECT(!page.has_extension_user_activation(document));
}
