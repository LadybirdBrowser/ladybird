/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/AllOf.h>
#include <AK/Array.h>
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
        browser_options.allow_popups = WebView::AllowPopups::Yes;
        browser_options.disable_sql_database = WebView::DisableSQLDatabase::Yes;
        web_content_options.is_test_mode = WebView::IsTestMode::Yes;
    }
};

class PageInfoApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(PageInfoApplication)

public:
    explicit PageInfoApplication(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions& request_server_options, WebView::WebContentOptions& web_content_options) override
    {
        Test::HeadlessApplication::create_platform_options(browser_options, request_server_options, web_content_options);
        browser_options.headless_mode = WebView::HeadlessMode::Text;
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

// Counts the page processes that start, and can end each of them right after its start.
class PageProcessLaunches {
public:
    PageProcessLaunches()
    {
        WebView::Application::process_manager().on_process_added = [this](WebView::Process& process) {
            if (process.type() != WebView::ProcessType::WebContent)
                return;
            ++m_count;
            // The process manager watches for the exit of a process only once this returns.
            if (m_ends_each)
                Core::deferred_invoke([pid = process.pid()] { MUST(Core::System::kill(pid, SIGKILL)); });
        };
    }

    ~PageProcessLaunches()
    {
        WebView::Application::process_manager().on_process_added = [](auto&) { };
    }

    void set_ends_each(bool ends_each) { m_ends_each = ends_each; }
    unsigned count() const { return m_count; }

    bool stay_at(unsigned count) const
    {
        return !Test::spin_until([&] { return m_count != count; }, AK::Duration::from_seconds(1));
    }

private:
    unsigned m_count { 0 };
    bool m_ends_each { false };
};

TEST_CASE(a_crashed_tab_whose_next_process_ends_at_once_waits_for_a_reload)
{
    Test::HeadlessTestEnvironment environment { "PageProcessEndsAtOnce"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    unsigned held_requests = 0;
    Test::PageServer server { [&](StringView path) {
        return Test::PageResponse { .body = path, .hold = path == "/held"sv && ++held_requests == 1 };
    } };
    auto page = server.url("127.0.0.1"sv, "/page"sv);
    auto held = server.url("127.0.0.1"sv, "/held"sv);
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& loop = Core::EventLoop::current();
    Optional<URL::URL> loaded;
    view->on_load_finish = [&](auto const& url) { loaded = url; };
    loop.spin_until([&] { return loaded.has_value(); });
    view->load_from_browser_ui(page);
    loop.spin_until([&] { return loaded == page; });

    PageProcessLaunches launches;
    launches.set_ends_each(true);
    auto crash_page = [&] { MUST(Core::System::kill(view->web_content_pid(), SIGKILL)); };
    auto lost_every_page = [&] { return view->crash_overlay_active() && !view->page().is_open(); };

    crash_page();
    loop.spin_until([&] { return launches.count() >= 1 && lost_every_page(); });
    if (!launches.stay_at(1)) {
        FAIL("The tab started another process");
        return;
    }
    EXPECT_EQ(view->crash_overlay_failed_url(), page.serialize());

    view->set_current_tab_of_window(false);
    view->set_system_visibility_state(Web::HTML::VisibilityState::Hidden);
    view->set_system_visibility_state(Web::HTML::VisibilityState::Visible);
    view->set_current_tab_of_window(true);
    EXPECT(launches.stay_at(1));

    view->reload();
    loop.spin_until([&] { return launches.count() > 1 && lost_every_page(); });
    auto count_after_reload = launches.count();
    EXPECT(launches.stay_at(count_after_reload));
    EXPECT_EQ(view->crash_overlay_failed_url(), page.serialize());

    launches.set_ends_each(false);
    loaded.clear();
    view->reload();
    loop.spin_until([&] { return loaded == page && !view->crash_overlay_active(); });
    EXPECT(view->page().is_open());

    // The crash cuts a load short. Reload starts that load again, although two processes were lost since.
    view->load_from_browser_ui(held);
    loop.spin_until([&] { return held_requests == 1; });
    launches.set_ends_each(true);
    crash_page();
    loop.spin_until([&] { return lost_every_page(); });
    EXPECT_EQ(view->crash_overlay_failed_url(), held.serialize());
    launches.set_ends_each(false);
    view->reload();
    loop.spin_until([&] { return loaded == held && !view->crash_overlay_active(); });
}

TEST_CASE(another_page_navigates_a_tab_whose_processes_all_ended)
{
    Test::HeadlessTestEnvironment environment { "NavigationByAnotherPage"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    Test::PageServer server { [](StringView path) { return Test::PageResponse { .body = path }; } };
    auto opener_url = server.url("127.0.0.1"sv, "/opener"sv);
    auto popup_url = server.url("localhost"sv, "/popup"sv);
    auto next_url = server.url("localhost"sv, "/next"sv);
    auto opener = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& loop = Core::EventLoop::current();
    Optional<URL::URL> loaded;
    opener->on_load_finish = [&](auto const& url) { loaded = url; };
    loop.spin_until([&] { return loaded.has_value(); });
    opener->load_from_browser_ui(opener_url);
    loop.spin_until([&] { return loaded == opener_url; });

    OwnPtr<WebView::HeadlessWebView> popup;
    Optional<URL::URL> loaded_in_popup;
    opener->on_new_web_view = [&](auto, auto, WebView::CanonicalTraversable& traversable) {
        popup = WebView::HeadlessWebView::create_child(*opener, traversable);
        popup->on_load_finish = [&](auto const& url) { loaded_in_popup = url; };
        return popup->handle();
    };
    opener->run_javascript(MUST(String::formatted("globalThis.popup = window.open('{}')", popup_url)));
    loop.spin_until([&] { return loaded_in_popup == popup_url; });
    VERIFY(&popup->page().client() != &opener->page().client());

    PageProcessLaunches launches;
    launches.set_ends_each(true);
    MUST(Core::System::kill(popup->web_content_pid(), SIGKILL));
    loop.spin_until([&] { return popup->crash_overlay_active() && !popup->page().is_open(); });

    auto navigate_popup = MUST(String::formatted("popup.location = '{}'", next_url));
    auto count = launches.count();
    opener->run_javascript(navigate_popup);
    loop.spin_until([&] { return launches.count() > count && !popup->page().is_open(); });
    EXPECT(launches.stay_at(launches.count()));

    launches.set_ends_each(false);
    opener->run_javascript(navigate_popup);
    loop.spin_until([&] { return loaded_in_popup == next_url && !popup->crash_overlay_active(); });

    // The process that replaces the lost one is still there when the navigation begins.
    MUST(Core::System::kill(popup->web_content_pid(), SIGKILL));
    loop.spin_until([&] { return popup->crash_overlay_active(); });
    EXPECT(popup->page().is_open());
    opener->run_javascript(MUST(String::formatted("popup.location = '{}'", popup_url)));
    loop.spin_until([&] { return loaded_in_popup == popup_url && !popup->crash_overlay_active(); });
}

// The browser closes the page of a lost process before the tab handles the loss.
TEST_CASE(a_navigation_before_the_tab_handles_the_loss_of_its_process)
{
    Test::HeadlessTestEnvironment environment { "NavigationBeforeCrashHandling"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    unsigned held_requests = 0;
    Test::PageServer server { [&](StringView path) {
        return Test::PageResponse { .body = path, .hold = path == "/held"sv && ++held_requests == 1 };
    } };
    auto page = server.url("127.0.0.1"sv, "/page"sv);
    auto next = server.url("127.0.0.1"sv, "/next"sv);
    auto held = server.url("127.0.0.1"sv, "/held"sv);
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& loop = Core::EventLoop::current();
    Optional<URL::URL> loaded;
    view->on_load_finish = [&](auto const& url) { loaded = url; };
    loop.spin_until([&] { return loaded.has_value(); });
    view->load_from_browser_ui(page);
    loop.spin_until([&] { return loaded == page; });

    auto once_page_is_lost = [&](Function<void()> action) {
        bool done = false;
        IGNORE_USE_IN_ESCAPING_LAMBDA Function<void()> check = [&] {
            if (view->page().is_open()) {
                Core::deferred_invoke([&] { check(); });
                return;
            }
            action();
            done = true;
        };
        check();
        loop.spin_until([&] { return done; });
    };
    auto crash_page = [&] { MUST(Core::System::kill(view->web_content_pid(), SIGKILL)); };
    auto shows = [&](URL::URL const& url) { return loaded == url && !view->crash_overlay_active(); };

    crash_page();
    once_page_is_lost([&] { view->load_from_browser_ui(next); });
    loop.spin_until([&] { return shows(next); });

    view->load_from_browser_ui(held);
    loop.spin_until([&] { return held_requests == 1; });
    crash_page();
    once_page_is_lost([&] { view->reload(); });
    loop.spin_until([&] { return shows(held); });

    crash_page();
    once_page_is_lost([&] { view->traverse_the_history_by_delta(-1); });
    loop.spin_until([&] { return shows(next); });

    // A WebDriver command that navigates handles the prompts of the page first.
    Optional<bool> handled_prompts;
    crash_page();
    once_page_is_lost([&] {
        view->run_webdriver_user_prompt_handling([&](auto response) { handled_prompts = !response.is_error(); });
        view->load_for_webdriver_navigation(page);
    });
    loop.spin_until([&] { return handled_prompts.has_value() && shows(page); });
    EXPECT_EQ(handled_prompts, true);

    // The process that replaces the lost one is lost as well.
    PageProcessLaunches launches;
    launches.set_ends_each(true);
    crash_page();
    once_page_is_lost([&] { view->load_from_browser_ui(page); });
    once_page_is_lost([&] {
        EXPECT_EQ(view->crash_overlay_failed_url(), page.serialize());
        launches.set_ends_each(false);
        loaded.clear();
        view->reload();
    });
    loop.spin_until([&] { return shows(page); });

    crash_page();
    once_page_is_lost([&] { auto closed_view = move(view); });
    EXPECT(launches.stay_at(launches.count()));
}

TEST_CASE(tabs_whose_processes_all_end_at_once_start_a_bounded_number)
{
    Test::HeadlessTestEnvironment environment { "EveryPageProcessEndsAtOnce"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto url = URL::Parser::basic_parse("data:text/html,page"sv).release_value();

    PageProcessLaunches launches;
    launches.set_ends_each(true);
    constexpr size_t tab_count = 4;
    Vector<NonnullOwnPtr<WebView::HeadlessWebView>> views;
    for (size_t i = 0; i < tab_count; ++i) {
        views.append(WebView::HeadlessWebView::create(theme, { 800, 600 }));
        views.last()->load_from_browser_ui(url);
    }

    Core::EventLoop::current().spin_until([&] {
        return all_of(views, [](auto const& view) { return view->crash_overlay_active() && !view->page().is_open(); });
    });
    auto count = launches.count();
    EXPECT(launches.stay_at(count));
    EXPECT(count <= 3 * tab_count);
}

TEST_CASE(a_headless_view_whose_processes_end_at_once_can_load_again)
{
    Test::HeadlessTestEnvironment environment { "HeadlessViewWithoutPage"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto view = Test::create_view();
    auto& loop = Core::EventLoop::current();

    PageProcessLaunches launches;
    launches.set_ends_each(true);
    MUST(Core::System::kill(view->web_content_pid(), SIGKILL));
    loop.spin_until([&] { return view->has_lost_stand_in_page(); });
    EXPECT(launches.stay_at(1));
    view->debug_request("dump-site-isolation-process-tree"sv);

    Optional<Web::WebDriver::Response> response;
    view->run_webdriver_user_prompt_handling([&](auto result) { response = move(result); });
    EXPECT(response.has_value() && !response->is_error());

    launches.set_ends_each(false);
    auto url = URL::Parser::basic_parse("data:text/html,page"sv).release_value();
    Optional<URL::URL> loaded;
    view->on_load_finish = [&](auto const& finished_url) { loaded = finished_url; };
    view->load_from_browser_ui(url);
    loop.spin_until([&] { return loaded == url; });
}

TEST_CASE(a_headless_page_that_crashes_after_every_load_stops_loading)
{
    Test::HeadlessTestEnvironment environment { "HeadlessPageCrashesAfterLoad"sv };
    auto app = TRY_OR_FAIL(environment.create_application<PageInfoApplication>(Array { "about:blank"sv }));
    unsigned requests = 0;
    Test::PageServer server { [&](StringView) {
        ++requests;
        return Test::PageResponse { .body = "page"sv };
    } };
    auto url = server.url("127.0.0.1"sv, "/page"sv);
    auto view = Test::create_view();
    unsigned loads = 0;
    bool crashes = true;
    view->on_load_finish = [&](auto const& finished_url) {
        if (finished_url != url)
            return;
        ++loads;
        if (crashes)
            Core::deferred_invoke([&] { MUST(Core::System::kill(view->web_content_pid(), SIGKILL)); });
    };

    view->load_from_browser_ui(url);
    Core::EventLoop::current().spin_until([&] { return loads == 5; });
    EXPECT(!Test::spin_until([&] { return requests > 5; }, AK::Duration::from_seconds(3)));

    crashes = false;
    view->load_from_browser_ui(url);
    Core::EventLoop::current().spin_until([&] { return loads == 6; });
}

TEST_CASE(headless_page_info_ends_when_no_page_process_stays)
{
    Test::HeadlessTestEnvironment environment { "HeadlessPageInfo"sv };
    auto app = TRY_OR_FAIL(environment.create_application<PageInfoApplication>(Array { "data:text/html,page"sv }));
    PageProcessLaunches launches;
    launches.set_ends_each(true);
    EXPECT_EQ(TRY_OR_FAIL(app->execute()), 1);
}

TEST_CASE(headless_page_info_is_that_of_a_page_asked_for_before_the_crash)
{
    Test::HeadlessTestEnvironment environment { "HeadlessPageInfoWaitingLoad"sv };
    Optional<URL::URL> asked_for;
    bool lost_next_page = false;
    bool served_asked_for = false;
    Test::PageServer server { [&](StringView path) -> Test::PageResponse {
        if (path == "/leaving"sv) {
            return { .body = "<!DOCTYPE html><img src='/held'><script>"
                             "addEventListener('pagehide', () => {"
                             "    const request = new XMLHttpRequest();"
                             "    request.open('GET', '/unloading', false);"
                             "    request.send();"
                             "});"
                             "location.href = `http://localhost:${location.port}/next`;"
                             "</script>"sv };
        }
        // The next document is activated only once this is answered.
        if (path == "/unloading"sv && !lost_next_page) {
            WebView::ViewImplementation::for_each_view([&](auto& view) {
                auto leaving_process = view.web_content_pid();
                view.load_from_browser_ui(*asked_for);
                WebView::WebContentClient::for_each_client([&](auto& client) {
                    if (client.pid() > 0 && client.pid() != leaving_process)
                        MUST(Core::System::kill(client.pid(), SIGKILL));
                    return IterationDecision::Continue;
                });
                lost_next_page = true;
                return IterationDecision::Break;
            });
        }
        if (path == "/asked-for"sv)
            served_asked_for = true;
        return { .body = path, .hold = path == "/held"sv };
    } };
    asked_for = server.url("127.0.0.1"sv, "/asked-for"sv);
    auto url = server.url("127.0.0.1"sv, "/leaving"sv).serialize().to_byte_string();
    auto app = TRY_OR_FAIL(environment.create_application<PageInfoApplication>(Array { url.view() }));
    EXPECT_EQ(TRY_OR_FAIL(app->execute()), 0);
    EXPECT(lost_next_page);
    EXPECT(served_asked_for);
}

TEST_CASE(headless_page_info_survives_the_crash_of_a_window_that_the_page_opened)
{
    Test::HeadlessTestEnvironment environment { "HeadlessPageInfoWindow"sv };
    Test::PageServer server { [](StringView path) -> Test::PageResponse {
        if (path == "/page"sv) {
            return { .body = "<!DOCTYPE html><img src='/held'>"
                             "<script>window.open(`http://localhost:${location.port}/window`, '_blank', 'noopener')</script>"sv };
        }
        return { .body = "window"sv, .hold = path == "/held"sv };
    } };
    auto url = server.url("127.0.0.1"sv, "/page"sv).serialize().to_byte_string();
    auto app = TRY_OR_FAIL(environment.create_application<PageInfoApplication>(Array { "--allow-popups"sv, url.view() }));

    Optional<u64> id_of_killed_view;
    auto timer = Core::Timer::create_repeating(AK::Duration::from_milliseconds(10), [&] {
        if (id_of_killed_view.has_value()) {
            if (!WebView::ViewImplementation::find_view_by_id(*id_of_killed_view).has_value())
                server.send_held_responses();
            return;
        }
        WebView::ViewImplementation::for_each_view([&](auto& view) {
            if (view.is_loading() || view.traversable().active_document().creation_url().serialize_path() != "/window"sv)
                return IterationDecision::Continue;
            id_of_killed_view = view.view_id();
            MUST(Core::System::kill(view.web_content_pid(), SIGKILL));
            return IterationDecision::Break;
        });
    });
    timer->start();
    EXPECT_EQ(TRY_OR_FAIL(app->execute()), 0);
    EXPECT(id_of_killed_view.has_value());
}
