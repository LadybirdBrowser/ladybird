/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/LexicalPath.h>
#include <AK/Random.h>
#include <AK/String.h>
#include <LibCore/ArgsParser.h>
#include <LibCore/EventLoop.h>
#include <LibCore/System.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/ProcessManager.h>
#include <LibWebView/ProcessSnapshot.h>
#include <LibWebView/TabPerformanceMonitor.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <signal.h>
#include <stdlib.h>

namespace {

class TestApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(TestApplication)

public:
    explicit TestApplication(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions&, WebView::WebContentOptions& web_content_options) override
    {
        browser_options.headless_mode.clear();
        browser_options.disable_sql_database = WebView::DisableSQLDatabase::Yes;
        web_content_options.is_test_mode = WebView::IsTestMode::Yes;
    }

    mutable Optional<Web::HTML::PreparedNavigationDescriptor> background_tab_navigation;

private:
    // Holds the source of a navigation opened in a new tab, as the Hub does, and leaves the navigation for the test to load.
    virtual void open_navigation_in_new_tab(Web::HTML::PreparedNavigationDescriptor navigation, Web::HTML::ActivateTab, WebView::ViewImplementation const*) const override
    {
        WebView::WebContentPage::hold_source_of_navigation(navigation);
        background_tab_navigation = move(navigation);
    }
};

// A view that leaves its new tabs to the application, as a view in the Hub does.
class ViewOpeningTabsInTheApplication final : public WebView::HeadlessWebView {
public:
    static NonnullOwnPtr<ViewOpeningTabsInTheApplication> create(Core::AnonymousBuffer theme)
    {
        auto view = adopt_own(*new ViewOpeningTabsInTheApplication(move(theme)));
        MUST(view->initialize_tab(Web::HTML::VisibilityState::Visible));
        return view;
    }

private:
    explicit ViewOpeningTabsInTheApplication(Core::AnonymousBuffer theme)
        : WebView::HeadlessWebView(move(theme), { 800, 600 })
    {
    }

    virtual WebView::ViewImplementation* create_view_for_new_tab_or_window(WebView::IsPrivate) override { return nullptr; }
};

}

static void test_crash_overlay(bool bidi_reload_only)
{
    Test::HeadlessTestEnvironment environment { "TestCrashOverlay"sv };
    auto const& test_directory = environment.directory();

    VERIFY(setenv("XDG_DATA_HOME", test_directory.characters(), 1) == 0);

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto view = WebView::HeadlessWebView::create(theme, { 1000, 700 });
    size_t loads_finished = 0;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };
    Core::EventLoop::current().spin_until([&] { return loads_finished >= 1; });

    auto evaluate = [&](StringView source) {
        Optional<JsonValue> result;
        view->on_request_alert = [&](Utf16String const& value) {
            result = MUST(JsonValue::from_string(value.to_utf8()));
            view->alert_closed();
        };
        view->run_javascript(MUST(String::formatted("alert(JSON.stringify(({}) ?? null))", source)));
        Core::EventLoop::current().spin_until([&] { return result.has_value(); });
        view->on_request_alert = nullptr;
        return result.release_value();
    };
    auto first_url = URL::Parser::basic_parse("data:text/html,<title>First</title>first-page"sv).release_value();
    auto failed_url = URL::Parser::basic_parse("data:text/html,<title>Failed page</title>original-page-content"sv).release_value();
    view->load_from_browser_ui(first_url);
    Core::EventLoop::current().spin_until([&] { return loads_finished >= 2; });
    view->load_from_browser_ui(failed_url);
    Core::EventLoop::current().spin_until([&] { return loads_finished >= 3; });
    auto history_step = view->traversable().session_history().current_step();

    auto crash_and_wait_for_screen = [&] {
        view->debug_request("crash-current-page"sv);
        Core::EventLoop::current().spin_until([&] { return view->crash_overlay_active(); });
        VERIFY(view->url() == failed_url);
        VERIFY(view->title() == "Failed page"_utf16);
        VERIFY(view->traversable().session_history().current_step() == history_step);
        VERIFY(view->traversable().session_history().current_entry().url == failed_url);
        VERIFY(view->crash_overlay_failed_url() == failed_url.serialize());
    };

    auto const& session_history = view->traversable().session_history();
    auto crash_and_load = [&](auto load) {
        Core::EventLoop::current().spin_until([&] { return !view->crash_overlay_active(); });
        view->debug_request("crash-current-page"sv);
        Core::EventLoop::current().spin_until([&] { return view->crash_overlay_active(); });
        auto loads_before = loads_finished;
        load();
        Core::EventLoop::current().spin_until([&] { return loads_finished > loads_before; });
    };

    auto check_bidi_reload = [&] {
        // A BiDi reload recovers the active document with its command's navigation ID, and dismisses the crash screen
        // once a frame is presented. Frames reach the UI over the compositor's connection, so the replacement
        // document's frame can be presented before the UI hears that the document activated.
        auto document_before_crash = view->traversable().active_document().id();
        auto navigation_id = Utf16String::from_utf8(generate_random_uuid());
        crash_and_load([view = view.ptr(), navigation_id] { view->reload_for_webdriver_bidi(WebView::BypassCache::No, navigation_id); });
        VERIFY(view->traversable().active_document().id() != document_before_crash);
        Core::EventLoop::current().spin_until([&] { return !view->crash_overlay_active(); });
    };

    if (bidi_reload_only) {
        check_bidi_reload();
        VERIFY(view->url() == failed_url);
        VERIFY(evaluate("document.body.textContent === 'original-page-content'"sv).as_bool());
        VERIFY(session_history.used_step_count() == 2);
        outln("PASS: BiDi reload recovers the crash overlay");
        return;
    }

    crash_and_wait_for_screen();
    view->reload();
    Core::EventLoop::current().spin_until([&] { return loads_finished >= 4; });
    VERIFY(evaluate("document.body.textContent === 'original-page-content'"sv).as_bool());
    VERIFY(evaluate("typeof ladybird === 'undefined'"sv).as_bool());
    VERIFY(view->traversable().session_history().current_step() == history_step);

    // Back from the crash screen must traverse the original history, without an
    // extra crash-document entry or losing the original forward destination.
    Core::EventLoop::current().spin_until([&] { return !view->crash_overlay_active(); });
    crash_and_wait_for_screen();
    view->traverse_the_history_by_delta(-1);
    Core::EventLoop::current().spin_until([&] { return loads_finished >= 5; });
    VERIFY(view->url() == first_url);
    VERIFY(evaluate("document.body.textContent === 'first-page'"sv).as_bool());
    view->traverse_the_history_by_delta(1);
    Core::EventLoop::current().spin_until([&] { return loads_finished >= 6; });
    VERIFY(view->url() == failed_url);
    VERIFY(evaluate("document.body.textContent === 'original-page-content'"sv).as_bool());

    // A load from the browser's UI navigates the tab whose document was lost as it would the document: to its URL, it
    // replaces its entry, to another it pushes one, and to a fragment of its URL it loads the URL again.
    crash_and_load([&] { view->load_from_browser_ui(failed_url); });
    VERIFY(session_history.current_step() == history_step);
    VERIFY(session_history.used_step_count() == 2);
    VERIFY(evaluate("document.body.textContent === 'original-page-content'"sv).as_bool());

    crash_and_load([&] { view->load_from_browser_ui(first_url); });
    VERIFY(session_history.used_step_count() == 3);
    VERIFY(evaluate("document.body.textContent === 'first-page'"sv).as_bool());

    auto first_url_with_fragment = first_url;
    first_url_with_fragment.set_fragment("fragment"sv);
    crash_and_load([&] { view->load_from_browser_ui(first_url_with_fragment); });
    VERIFY(session_history.used_step_count() == 4);
    VERIFY(view->url() == first_url_with_fragment);
    VERIFY(evaluate("document.body.textContent === 'first-page'"sv).as_bool());

    crash_and_load([&] { view->load_html("<title>HTML</title>loaded-html"sv); });
    VERIFY(session_history.used_step_count() == 5);
    VERIFY(evaluate("document.body.textContent === 'loaded-html'"sv).as_bool());

    check_bidi_reload();
    VERIFY(evaluate("document.body.textContent === 'loaded-html'"sv).as_bool());
    VERIFY(session_history.used_step_count() == 5);
    outln("PASS: native crash overlay state, reload and history");
}

TEST_CASE(crash_overlay)
{
    test_crash_overlay(false);
}

TEST_CASE(bidi_crash_recovery)
{
    test_crash_overlay(true);
}

static Vector<Web::InputEvent> input_events_of_every_kind()
{
    auto mouse_event = [](Web::MouseEvent::Type type) {
        return Web::MouseEvent { .type = type, .position = { 10, 10 }, .screen_position = { 10, 10 } };
    };
    Vector<Web::InputEvent> events;
    events.append(mouse_event(Web::MouseEvent::Type::MouseMove));
    events.append(mouse_event(Web::MouseEvent::Type::MouseDown));
    events.append(mouse_event(Web::MouseEvent::Type::MouseUp));
    events.append(mouse_event(Web::MouseEvent::Type::MouseLeave));
    auto wheel = mouse_event(Web::MouseEvent::Type::MouseWheel);
    wheel.wheel_delta_y = 10;
    events.append(move(wheel));
    auto touch = mouse_event(Web::MouseEvent::Type::MouseDown);
    touch.pointer_data = Web::PointerInputData { Web::PointerProperties { .pointer_id = 2, .pointer_type = Web::PointerType::Touch } };
    events.append(move(touch));
    events.append(Web::KeyEvent { .type = Web::KeyEvent::Type::KeyDown, .key = Web::UIEvents::Key_A, .code_point = 'a' });
    events.append(Web::KeyEvent { .type = Web::KeyEvent::Type::KeyUp, .key = Web::UIEvents::Key_A, .code_point = 'a' });
    events.append(Web::DragEvent { .type = Web::DragEvent::Type::DragStart, .position = { 10, 10 }, .screen_position = { 10, 10 }, .button = Web::UIEvents::MouseButton::Primary, .buttons = Web::UIEvents::MouseButton::Primary, .modifiers = Web::UIEvents::KeyModifier::Mod_None, .files = {}, .browser_data = {} });
    events.append(Web::PinchEvent { .position = { 10, 10 }, .scale_delta = 0.5 });
    return events;
}

// Leaves the view's page closed, with no client, until the event loop runs the crash handling that was deferred.
static void lose_page_process(WebView::HeadlessWebView& view)
{
    auto client = view.page().client().make_weak_ptr<WebView::WebContentClient>();
    auto child_id = client->child_id();
    auto pid = client->pid();

    // The messages of the process being handled hold its client, so stop it from sending more.
    MUST(Core::System::kill(pid, SIGSTOP));
    Core::EventLoop::current().spin_until([&] { return client->ref_count() == 1; });

    client->shutdown();
    auto& processes = WebView::Application::process_manager();
    processes.on_process_exited(processes.remove_process(child_id).release_value(), {});
    MUST(Core::System::kill(pid, SIGKILL));

    EXPECT(!client);
    EXPECT(!view.page().is_open());
    EXPECT(!view.crash_overlay_active());
}

TEST_CASE(use_of_a_tab_whose_process_is_gone)
{
    Test::HeadlessTestEnvironment environment { "TabWithoutProcess"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    (void)WebView::TabPerformanceMonitor::the();
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& loop = Core::EventLoop::current();
    unsigned loads = 0;
    view->on_load_finish = [&](auto const&) { ++loads; };
    loop.spin_until([&] { return loads != 0; });

    auto url = URL::Parser::basic_parse("data:text/html,page"sv).release_value();
    view->load_from_browser_ui(url);
    loop.spin_until([&] { return loads == 2; });

    lose_page_process(*view);
    for (auto& event : input_events_of_every_kind())
        view->enqueue_input_event(move(event));

    (void)WebView::process_snapshots(WebView::Application::process_manager());
    WebView::Application::settings().set_config_variable(WebView::ConfigVariableID::ShowTabPerformanceMonitor, true);
    EXPECT(view->webdriver_session_history().as_object().get("webContentProcessID"sv)->is_null());
    EXPECT(view->take_screenshot(WebView::ViewImplementation::ScreenshotType::Full)->is_rejected());
    EXPECT(view->take_dom_node_screenshot(1)->is_rejected());
    EXPECT(!view->page().is_open());

    loop.spin_until([&] { return view->crash_overlay_active(); });
    EXPECT_EQ(view->crash_overlay_failed_url(), url.serialize());

    auto loads_before_reload = loads;
    view->reload();
    loop.spin_until([&] { return loads > loads_before_reload && !view->crash_overlay_active(); });
    EXPECT_EQ(view->url(), url);
    EXPECT(view->page().is_open());
}

TEST_CASE(link_in_background_tab_loads_after_its_source_process_is_gone)
{
    Test::HeadlessTestEnvironment environment { "LinkFromTabWithoutProcess"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    Test::PageServer server { [](StringView path) {
        if (path == "/source"sv)
            return Test::PageResponse { .body = "<a href=/linked style='position: fixed; inset: 0'>link</a>"sv };
        return Test::PageResponse { .body = "linked"sv };
    } };
    auto view = ViewOpeningTabsInTheApplication::create(theme);
    auto& loop = Core::EventLoop::current();
    auto source_url = server.url("127.0.0.1"sv, "/source"sv);
    bool source_loaded = false;
    view->on_load_finish = [&](auto const& url) { source_loaded |= url == source_url; };
    view->load_from_browser_ui(source_url);
    loop.spin_until([&] { return source_loaded; });

    bool hovers_link = false;
    view->on_link_hover = [&](auto const&) { hovers_link = true; };
    Web::MouseEvent mouse_event { .type = Web::MouseEvent::Type::MouseMove, .position = { 50, 50 }, .screen_position = { 50, 50 } };
    view->enqueue_input_event(mouse_event.clone_without_browser_data());
    loop.spin_until([&] { return hovers_link; });

    mouse_event.type = Web::MouseEvent::Type::MouseDown;
    mouse_event.button = Web::UIEvents::MouseButton::Middle;
    mouse_event.buttons = Web::UIEvents::MouseButton::Middle;
    mouse_event.click_count = 1;
    view->enqueue_input_event(mouse_event.clone_without_browser_data());
    mouse_event.type = Web::MouseEvent::Type::MouseUp;
    mouse_event.buttons = Web::UIEvents::MouseButton::None;
    view->enqueue_input_event(move(mouse_event));
    loop.spin_until([&] { return app->background_tab_navigation.has_value(); });
    lose_page_process(*view);

    auto linked_url = server.url("127.0.0.1"sv, "/linked"sv);
    auto background_view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    bool linked_loaded = false;
    background_view->on_load_finish = [&](auto const& url) { linked_loaded |= url == linked_url; };
    background_view->load(app->background_tab_navigation.release_value());
    loop.spin_until([&] { return linked_loaded; });
}

TEST_CASE(a_load_that_an_extension_starts_in_a_crashed_tab_is_displayed)
{
    Test::HeadlessTestEnvironment environment { "ExtensionLoadAfterCrash"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    unsigned pending_requests = 0;
    Test::PageServer server { [&](StringView path) {
        if (path == "/pending"sv) {
            ++pending_requests;
            return Test::PageResponse { .hold = true };
        }
        return Test::PageResponse { .body = "<!DOCTYPE html>page"sv };
    } };
    auto page = server.url("127.0.0.1"sv, "/page"sv);
    auto pending = server.url("127.0.0.1"sv, "/pending"sv);
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& loop = Core::EventLoop::current();
    Optional<URL::URL> loaded;
    view->on_load_finish = [&](auto const& url) { loaded = url; };
    loop.spin_until([&] { return loaded.has_value(); });
    view->load_from_browser_ui(page);
    loop.spin_until([&] { return loaded == page; });

    view->debug_request("crash-current-page"sv);
    loop.spin_until([&] { return view->crash_overlay_active(); });
    EXPECT_EQ(view->displayed_url(), page);
    view->load_for_extension(pending);
    loop.spin_until([&] { return pending_requests == 1; });
    EXPECT_EQ(view->displayed_url(), pending);
}
