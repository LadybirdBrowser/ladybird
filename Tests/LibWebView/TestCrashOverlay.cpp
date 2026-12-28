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
#include <LibCore/Timer.h>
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
        view->on_request_alert = [&](auto const&, Utf16String const& value) {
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

    // A javascript: URL has no document to run in, and leaves what a reload recovers as it was.
    crash_and_load([&] {
        view->load_from_browser_ui(URL::Parser::basic_parse("javascript:void 0"sv).release_value());
        view->reload();
    });
    VERIFY(evaluate("document.body.textContent === 'loaded-html'"sv).as_bool());
    VERIFY(session_history.used_step_count() == 5);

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

TEST_CASE(pending_history_input_does_not_interrupt_crash_recovery)
{
    Test::HeadlessTestEnvironment environment { "PendingCrashInput"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    unsigned loads = 0;
    view->on_load_finish = [&](auto const&) { ++loads; };
    Core::EventLoop::current().spin_until([&] { return loads != 0; });

    unsigned requests = 0;
    Test::PageServer server { [&](StringView path) {
        return Test::PageResponse { .body = "retry"sv, .hold = path == "/retry"sv && ++requests == 1 };
    } };
    auto destination = server.url("127.0.0.1"sv, "/retry"sv);
    view->load_from_browser_ui(destination);
    Core::EventLoop::current().spin_until([&] { return requests == 1; });
    EXPECT_EQ(view->displayed_url(), destination);
    unsigned navigations = 0;
    view->on_before_browser_initiated_navigation = [&] { ++navigations; };
    view->enqueue_input_event(Web::KeyEvent {
        .type = Web::KeyEvent::Type::KeyDown,
        .key = Web::UIEvents::Key_Left,
        .modifiers = WebView::ViewImplementation::history_traversal_key_modifier(),
    });
    view->enqueue_input_event(Web::MouseEvent {
        .type = Web::MouseEvent::Type::MouseUp,
        .position = {},
        .screen_position = {},
        .button = Web::UIEvents::MouseButton::Forward,
    });
    view->page().client().shutdown();
    Core::EventLoop::current().spin_until([&] { return view->crash_overlay_active(); });
    Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(navigations, 0u);
    EXPECT_EQ(view->crash_overlay_failed_url(), destination.serialize());
    auto before_reload = loads;
    view->reload();
    Core::EventLoop::current().spin_until([&] { return loads > before_reload; });
    EXPECT_EQ(view->url(), destination);
}

TEST_CASE(crash_overlay_retries_the_navigation_started_during_page_close)
{
    Test::HeadlessTestEnvironment environment { "DeferredCrashRecovery"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& loop = Core::EventLoop::current();
    unsigned loads = 0;
    view->on_load_finish = [&](auto const&) { ++loads; };
    loop.spin_until([&] { return loads != 0; });

    unsigned requests = 0;
    Test::PageServer server { [&](StringView path) {
        return Test::PageResponse { .body = path, .hold = ++requests == 1 };
    } };
    auto first = server.url("127.0.0.1"sv, "/first"sv);
    auto second = server.url("127.0.0.1"sv, "/second"sv);
    view->set_has_system_focus(true);
    bool locked = false;
    view->on_pointer_lock_change = [&](bool has_lock, auto const&) {
        locked = has_lock;
        if (locked) {
            view->did_capture_pointer();
            return;
        }
        EXPECT(view->page().is_open());
        view->load_from_browser_ui(second);
        EXPECT(view->traversable().has_uncommitted_navigation());
        EXPECT_EQ(view->displayed_url(), second);
    };
    view->run_javascript("onkeydown = () => document.body.requestPointerLock()"_string);
    view->enqueue_input_event(Web::KeyEvent { .type = Web::KeyEvent::Type::KeyDown, .key = Web::UIEvents::Key_A });
    view->enqueue_input_event(Web::KeyEvent { .type = Web::KeyEvent::Type::KeyUp, .key = Web::UIEvents::Key_A });
    loop.spin_until([&] { return locked; });
    view->load_from_browser_ui(first);
    loop.spin_until([&] { return requests == 1; });
    EXPECT_EQ(view->displayed_url(), first);

    EXPECT(locked);
    view->page().client().shutdown();
    EXPECT(!locked);
    loop.spin_until([&] { return view->crash_overlay_active(); });
    EXPECT_EQ(view->crash_overlay_failed_url(), second.serialize());
    auto before_reload = loads;
    view->reload();
    loop.spin_until([&] { return loads > before_reload; });
    EXPECT_EQ(view->url(), second);
}

TEST_CASE(pending_child_history_input_does_not_interrupt_crash_recovery)
{
    Test::HeadlessTestEnvironment environment { "PendingChildInput"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    String parent;
    Test::PageServer server { [&](StringView path) {
        return Test::PageResponse { .body = path == "/parent"sv ? parent.bytes_as_string_view() : "child"sv };
    } };
    parent = MUST(String::formatted(R"(<iframe src="{}"></iframe>)", server.url("localhost"sv, "/child"sv)));
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    unsigned loads = 0;
    view->on_load_finish = [&](auto const&) { ++loads; };
    Core::EventLoop::current().spin_until([&] { return loads == 1; });
    view->load_from_browser_ui(server.url("127.0.0.1"sv, "/first"sv));
    Core::EventLoop::current().spin_until([&] { return loads == 2; });
    auto url = server.url("127.0.0.1"sv, "/parent"sv);
    view->load_from_browser_ui(url);
    Core::EventLoop::current().spin_until([&] { return loads == 3; });

    auto& traversable = view->traversable();
    VERIFY(traversable.children().size() == 1);
    auto& child = *traversable.children().first();
    auto child_page = traversable.page_hosting(child);
    VERIFY(child_page && &child_page->client() != &view->page().client());
    traversable.set_focused_navigable(child, *child_page);
    VERIFY(traversable.focused_navigable_host() == child_page);
    unsigned navigations = 0;
    view->on_before_browser_initiated_navigation = [&] { ++navigations; };
    view->enqueue_input_event(Web::KeyEvent {
        .type = Web::KeyEvent::Type::KeyDown,
        .key = Web::UIEvents::Key_Left,
        .modifiers = WebView::ViewImplementation::history_traversal_key_modifier(),
    });
    view->page().client().shutdown();
    Core::EventLoop::current().spin_until([&] { return view->crash_overlay_active(); });
    Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT(!child_page->is_open());
    EXPECT_EQ(navigations, 0u);
    EXPECT_EQ(view->crash_overlay_failed_url(), url.serialize());

    auto before_reload = loads;
    view->reload();
    Core::EventLoop::current().spin_until([&] { return loads > before_reload; });
    EXPECT_EQ(view->url(), url);
    EXPECT_EQ(traversable.children().size(), 1u);
}

TEST_CASE(crash_during_a_history_step_that_changes_a_frame_too)
{
    Test::HeadlessTestEnvironment environment { "CrashDuringHistoryStep"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    String parent;
    Test::PageServer server { [&](StringView path) {
        return Test::PageResponse { .body = path == "/parent"sv ? parent.bytes_as_string_view() : R"(<script>
            const block = milliseconds => { const end = performance.now() + milliseconds; while (performance.now() < end) {} };
            onmessage = () => history.pushState(1, "");
            onpopstate = () => block(2000);
        </script>)"sv };
    } };
    parent = MUST(String::formatted(R"(<script>
            const block = milliseconds => {{ const end = performance.now() + milliseconds; while (performance.now() < end) {{}} }};
            navigation.onnavigate = event => {{ if (event.navigationType === "traverse") setTimeout(() => block(500), 0); }};
        </script><iframe src="{}"></iframe>)",
        server.url("localhost"sv, "/child"sv)));
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    unsigned loads = 0;
    view->on_load_finish = [&](auto const&) { ++loads; };
    Core::EventLoop::current().spin_until([&] { return loads == 1; });
    auto url = server.url("127.0.0.1"sv, "/parent"sv);
    view->load_from_browser_ui(url);
    Core::EventLoop::current().spin_until([&] { return loads == 2; });

    auto& traversable = view->traversable();
    VERIFY(traversable.children().size() == 1);
    auto frame_page = traversable.page_hosting(*traversable.children().first());
    VERIFY(frame_page && &frame_page->client() != &view->page().client());
    auto initial_steps = traversable.session_history().used_step_count();
    view->run_javascript("history.pushState(1, '')"_string);
    Core::EventLoop::current().spin_until([&] { return traversable.session_history().used_step_count() == initial_steps + 1; });
    view->run_javascript("frames[0].postMessage('push', '*')"_string);
    Core::EventLoop::current().spin_until([&] { return traversable.session_history().used_step_count() == initial_steps + 2; });

    // The frame's process gets its part of the step first, and is still busy with it when the page's process ends.
    view->run_javascript("history.go(-2)"_string);
    bool step_is_under_way = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(1000), [&] { step_is_under_way = true; });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return step_is_under_way; });
    EXPECT(traversable.has_pending_history_steps());
    view->page().client().shutdown();
    Core::EventLoop::current().spin_until([&] { return view->crash_overlay_active(); });
    Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);

    auto loads_before_reload = loads;
    view->reload();
    Core::EventLoop::current().spin_until([&] { return loads > loads_before_reload; });
    EXPECT_EQ(view->url(), url);
}

TEST_CASE(crash_discards_pending_child_shortcut)
{
    Test::HeadlessTestEnvironment environment { "PendingChildShortcut"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    String parent;
    Test::PageServer server { [&](StringView path) {
        return Test::PageResponse { .body = path == "/parent"sv ? parent.bytes_as_string_view() : "child"sv };
    } };
    parent = MUST(String::formatted(R"(<iframe src="{}"></iframe>)", server.url("localhost"sv, "/child"sv)));
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    unsigned loads = 0;
    view->on_load_finish = [&](auto const&) { ++loads; };
    Core::EventLoop::current().spin_until([&] { return loads == 1; });
    auto url = server.url("127.0.0.1"sv, "/parent"sv);
    view->load_from_browser_ui(url);
    Core::EventLoop::current().spin_until([&] { return loads == 2; });

    auto& traversable = view->traversable();
    VERIFY(traversable.children().size() == 1);
    auto& child = *traversable.children().first();
    auto child_page = traversable.page_hosting(child);
    VERIFY(child_page && &child_page->client() != &view->page().client());
    traversable.set_focused_navigable(child, *child_page);
    VERIFY(traversable.focused_navigable_host() == child_page);
    unsigned callbacks = 0;
    view->on_finish_handling_key_event = [&](auto const&) { ++callbacks; };
    view->enqueue_input_event(Web::KeyEvent {
        .type = Web::KeyEvent::Type::KeyDown,
        .key = Web::UIEvents::Key_P,
        .modifiers = Web::UIEvents::Mod_Ctrl,
    });
    view->page().client().shutdown();
    Core::EventLoop::current().spin_until([&] { return view->crash_overlay_active(); });
    Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT(!child_page->is_open());
    EXPECT_EQ(callbacks, 0u);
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

    unsigned finished_keys = 0;
    view->on_finish_handling_key_event = [&](auto const&) { ++finished_keys; };
    unsigned finished_mouse_events = 0;
    view->on_finish_handling_mouse_event = [&](auto const&, auto result) {
        EXPECT_EQ(result, Web::EventResult::Dropped);
        ++finished_mouse_events;
    };

    lose_page_process(*view);
    for (auto& event : input_events_of_every_kind())
        view->enqueue_input_event(move(event));

    (void)WebView::process_snapshots(WebView::Application::process_manager());
    WebView::Application::settings().set_config_variable(WebView::ConfigVariableID::ShowTabPerformanceMonitor, true);
    EXPECT(view->webdriver_session_history().as_object().get("webContentProcessID"sv)->is_null());
    EXPECT(view->take_screenshot(WebView::ViewImplementation::ScreenshotType::Full)->is_rejected());
    EXPECT(view->take_dom_node_screenshot(1)->is_rejected());
    EXPECT(!view->page().is_open());

    loop.spin_until([&] { return view->crash_overlay_active() && finished_keys >= 2 && finished_mouse_events >= 5; });
    EXPECT_EQ(view->crash_overlay_failed_url(), url.serialize());
    EXPECT_EQ(finished_keys, 2u);
    EXPECT_EQ(finished_mouse_events, 5u);

    auto loads_before_reload = loads;
    view->reload();
    loop.spin_until([&] { return loads > loads_before_reload && !view->crash_overlay_active(); });
    EXPECT_EQ(view->url(), url);
    EXPECT(view->page().is_open());
}

TEST_CASE(a_load_cut_short_by_a_crash_is_displayed_only_while_no_page_can_draw)
{
    Test::HeadlessTestEnvironment environment { "LoadCutShortByCrash"sv };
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

    view->load_for_extension(pending);
    loop.spin_until([&] { return pending_requests == 1; });
    EXPECT_EQ(view->displayed_url(), page);

    view->debug_request("crash-current-page"sv);
    loop.spin_until([&] { return view->crash_overlay_active(); });
    EXPECT_EQ(view->crash_overlay_failed_url(), pending.serialize());
    view->reload();
    loop.spin_until([&] { return pending_requests == 2; });
    EXPECT_EQ(view->displayed_url(), pending);
}
