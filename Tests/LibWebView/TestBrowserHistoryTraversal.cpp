/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/Array.h>
#include <AK/LexicalPath.h>
#include <AK/String.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/System.h>
#include <LibCore/Timer.h>
#include <LibGfx/SystemTheme.h>
#include <LibHTTP/Cookie/ParsedCookie.h>
#include <LibIPC/Transport.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/UIEvents/KeyCode.h>
#include <LibWebCommon/UIEvents/MouseButton.h>
#include <LibWebCommon/WebView/ConsoleOutput.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CookieJar.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/ProcessResponsiveness.h>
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

    bool has_spare_web_content_process() const
    {
        return WebView::Application::has_spare_web_content_process();
    }

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions&, WebView::WebContentOptions& web_content_options) override
    {
        browser_options.headless_mode = WebView::HeadlessMode::Test;
        browser_options.allow_popups = WebView::AllowPopups::Yes;
        browser_options.disable_sql_database = WebView::DisableSQLDatabase::Yes;
        web_content_options.is_test_mode = WebView::IsTestMode::Yes;
        // The navigation API fires no events at a document of an opaque origin, so the reload test's page is a file.
        web_content_options.file_scheme_urls_have_tuple_origins = WebView::FileSchemeUrlsHaveTupleOrigins::Yes;
    }

    virtual Optional<WebView::ViewImplementation&> open_blank_new_tab(Web::HTML::ActivateTab, WebView::ViewImplementation const*, MayBePrivate) const override
    {
        ++m_new_tab_requests;
        return {};
    }

    u64 new_tab_requests() const { return m_new_tab_requests; }

private:
    mutable u64 m_new_tab_requests { 0 };
};

void press_history_traversal_key(WebView::ViewImplementation& view, Web::UIEvents::KeyCode key)
{
    view.enqueue_input_event(Web::KeyEvent {
        .type = Web::KeyEvent::Type::KeyDown,
        .key = key,
        .modifiers = WebView::ViewImplementation::history_traversal_key_modifier(),
        .code_point = 0,
        .browser_data = nullptr,
    });
}

void press_history_traversal_button(WebView::ViewImplementation& view, Web::UIEvents::MouseButton button)
{
    for (auto type : { Web::MouseEvent::Type::MouseDown, Web::MouseEvent::Type::MouseUp }) {
        view.enqueue_input_event(Web::MouseEvent {
            .type = type,
            .position = { 10, 10 },
            .screen_position = { 10, 10 },
            .button = button,
            .buttons = type == Web::MouseEvent::Type::MouseDown ? button : Web::UIEvents::MouseButton::None,
            .click_count = 1,
        });
    }
}

}

// Browser-UI traversals resolve their target at their queue position. Presses made before that position compose into
// one traversal, and a press made while it is loading supersedes its target.
//
// The browser's back and forward keys are matched in the UI process once WebContent reports them unhandled, so a
// page's keydown handler must be able to consume them, and an unconsumed press must traverse the session history.

TEST_CASE(browser_history_traversal)
{
    Test::HeadlessTestEnvironment environment { "TestBrowserHistoryTraversal"sv };
    auto const& test_config_directory = environment.directory();

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    // NB: Spare processes are off by default, and this test checks how a view adopts one.
    auto tab_settings = app->settings().tab_settings();
    tab_settings.keep_spare_web_content_process = true;
    app->settings().set_tab_settings(tab_settings);

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });

    size_t loads_started = 0;
    view->on_load_start = [&] { ++loads_started; };

    size_t loads_finished = 0;
    Optional<String> last_finished_load;
    view->on_load_finish = [&](URL::URL const& url) {
        ++loads_finished;
        last_finished_load = url.serialize();
    };

    size_t browser_history_traversals_completed = 0;
    view->on_browser_history_traversal_complete = [&] { ++browser_history_traversals_completed; };

    // Wait out the initial about:blank load; navigating before it completes would drop the navigation.
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 1; });

    // A spare can create its initial traversable before a view adopts it. Preserve that entry across assignment.
    Core::EventLoop::current().spin_until([&]() { return app->has_spare_web_content_process(); });
    // A page ID that was never handed out is refused by every client, spare ones included.
    WebView::WebContentClient::for_each_client([](auto& client) {
        VERIFY(!client.may_act_for_page(0));
        return IterationDecision::Continue;
    });
    auto spare_view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });
    VERIFY(spare_view->traversable().session_history().current_step() == 0);
    VERIFY(spare_view->traversable().session_history().current_entry().url == URL::about_blank());

    size_t spare_view_loads_finished = 0;
    spare_view->on_load_finish = [&](auto const&) { ++spare_view_loads_finished; };
    auto spare_view_url = URL::Parser::basic_parse("data:text/html,spare-process-navigation"sv).release_value();
    spare_view->load_from_browser_ui(spare_view_url);
    Core::EventLoop::current().spin_until([&]() { return spare_view_loads_finished == 1; });
    VERIFY(spare_view->url() == spare_view_url);
    // The page a spare process was started with is one its client may act for, and a page ID the client
    // was never given stays refused.
    VERIFY(spare_view->page().client().may_act_for_page(spare_view->page().id()));
    VERIFY(!spare_view->page().client().may_act_for_page(0));

    auto url_a = URL::Parser::basic_parse("data:text/html,<title>A</title>first"sv).release_value();
    auto url_b = URL::Parser::basic_parse("data:text/html,<title>B</title>second"sv).release_value();
    auto url_c = URL::Parser::basic_parse("data:text/html,<title>C</title>third"sv).release_value();
    auto url_d = URL::Parser::basic_parse("data:text/html,<title>D</title><script>window.preventNextKeydown=true;addEventListener('keydown',e=>{if(window.preventNextKeydown){window.preventNextKeydown=false;e.preventDefault()}});window.preventNextMouseup=true;addEventListener('mouseup',e=>{if(window.preventNextMouseup){window.preventNextMouseup=false;e.preventDefault()}})</script>fourth"sv).release_value();

    auto view_is_at = [&](URL::URL const& url) { return view->url().serialize() == url.serialize(); };
    // Waiting for the destination's load to finish, as well as for its URL, keeps the next step from racing the
    // destination document. A traversal through other entries may or may not finish their loads on the way.
    auto wait_until_at = [&](URL::URL const& url) {
        last_finished_load.clear();
        Core::EventLoop::current().spin_until([&] { return last_finished_load == url.serialize() && view_is_at(url); });
    };

    view->load_from_browser_ui(url_a);
    wait_until_at(url_a);
    view->load_from_browser_ui(url_b);
    wait_until_at(url_b);
    view->load_from_browser_ui(url_c);
    wait_until_at(url_c);
    view->load_from_browser_ui(url_d);
    wait_until_at(url_d);

    auto back_menu_items = view->session_history_traversal_items(-1);
    VERIFY(back_menu_items.size() == 3);
    VERIFY(back_menu_items[0].step == 2);
    VERIFY(back_menu_items[1].step == 1);
    VERIFY(back_menu_items[2].step == 0);

    // Revoking the intercepted traversal to A must leave D current for the Back queued behind it.
    auto operation_id = app->allocate_ui_process_cross_process_id();
    auto& traversable = view->traversable();
    auto check_id = app->allocate_ui_process_cross_process_id();
    traversable.pause_traversal_for_testing({ .check_id = check_id, .page = &view->page(), .target_step = back_menu_items.last().step });
    traversable.enqueue_history_operation(operation_id, Web::ResumeTraverseHistoryOperationParameters { .check_id = check_id }, view->page());
    traversable.revoke_history_operation(view->page(), operation_id);
    traversable.append_history_queue_steps([&](auto promise) {
        VERIFY(view_is_at(url_d));
        promise->resolve({});
    });

    view->traverse_the_history_by_delta(-1);
    wait_until_at(url_c);
    view->traverse_the_history_by_delta(-1);
    wait_until_at(url_b);
    view->traverse_the_history_by_delta(-1);
    wait_until_at(url_a);

    // The Back at the start of history has no entry to select. The Forwards behind it, queued in the same turn,
    // traverse one entry each, through B to C.
    view->traverse_the_history_by_delta(-1);
    view->traverse_the_history_by_delta(1);
    view->traverse_the_history_by_delta(1);
    wait_until_at(url_c);

    view->traverse_the_history_by_delta(1);
    wait_until_at(url_d);

    // Page D consumes the first keydown, so only the second press may traverse. A consumed press that wrongly
    // traversed would shift every traversal below by one entry and leave the final wait stuck short of C.
    press_history_traversal_key(*view, Web::UIEvents::KeyCode::Key_Left);
    press_history_traversal_key(*view, Web::UIEvents::KeyCode::Key_Left);
    wait_until_at(url_c);

    press_history_traversal_key(*view, Web::UIEvents::KeyCode::Key_Left);
    wait_until_at(url_b);

    press_history_traversal_key(*view, Web::UIEvents::KeyCode::Key_Right);
    wait_until_at(url_c);

    view->traverse_the_history_by_delta(1);
    wait_until_at(url_d);

    // Page D cancels the first mouseup, so only the second back button press may traverse.
    press_history_traversal_button(*view, Web::UIEvents::MouseButton::Backward);
    press_history_traversal_button(*view, Web::UIEvents::MouseButton::Backward);
    wait_until_at(url_c);

    press_history_traversal_button(*view, Web::UIEvents::MouseButton::Backward);
    wait_until_at(url_b);

    press_history_traversal_button(*view, Web::UIEvents::MouseButton::Forward);
    wait_until_at(url_c);

    // An absolute target selected from the history menu queues like a button press. The Forward queued behind it
    // selects its entry once A is current, and traverses to B.
    view->traverse_the_history_to_step(back_menu_items.last().step);
    view->traverse_the_history_by_delta(1);
    wait_until_at(url_b);

    view->traverse_the_history_by_delta(1);
    wait_until_at(url_c);

    // A javascript: URL that evaluates without producing a document still terminates the UI-initiated load. Keep its
    // start and cancellation notifications paired so the cancellation is correlated with this load.
    auto javascript_url = URL::Parser::basic_parse("javascript:void(0)"sv).release_value();
    auto loads_started_before_javascript_url = loads_started;
    auto loads_finished_before_javascript_url = loads_finished;
    view->load_from_browser_ui(javascript_url);
    Core::EventLoop::current().spin_until([&] { return loads_finished > loads_finished_before_javascript_url; });
    VERIFY(loads_started == loads_started_before_javascript_url + 1);
    VERIFY(view_is_at(url_c));

    view->traverse_the_history_to_step(back_menu_items.last().step);
    wait_until_at(url_a);

    auto completed_traversals_before_history_boundary = browser_history_traversals_completed;
    bool history_boundary_traversal_ready = false;
    view->traverse_the_history_by_delta(-1, [&] {
        history_boundary_traversal_ready = true;
    });
    Core::EventLoop::current().spin_until([&] { return history_boundary_traversal_ready; });
    VERIFY(browser_history_traversals_completed == completed_traversals_before_history_boundary + 1);

    // Reopening a closed tab restores its history into a view whose process is still starting up.
    auto closed_tab_history = view->session_history_snapshot();
    auto closed_tab_url = view->url();

    // Closing a view may synchronously cause the UI to generate input, geometry, and visibility events while removing
    // the view from its container. Events received after the browsing context closes must be discarded.
    bool did_close = false;
    view->on_close = [&] {
        Web::MouseEvent event {};
        event.type = Web::MouseEvent::Type::MouseLeave;
        view->enqueue_input_event(move(event));
        view->set_window_position({ 0, 0 });
        view->set_window_size({ 800, 600 });
        view->set_system_visibility_state(Web::HTML::VisibilityState::Hidden);
        did_close = true;
    };
    view->request_close();
    Core::EventLoop::current().spin_until([&] { return did_close; });
    Core::EventLoop::current().spin_until([&] { return app->has_spare_web_content_process(); });

    // Take the spare, so the restored view launches a process of its own the way a private window's tab does. A
    // spare is relaunched from a deferred task, so none is available until the event loop next runs.
    auto restored_theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto spare_consumer = WebView::HeadlessWebView::create(restored_theme, { 800, 600 });
    VERIFY(!app->has_spare_web_content_process());

    auto restored_view = WebView::HeadlessWebView::create(restored_theme, { 800, 600 });
    VERIFY(&restored_view->page().client() != &spare_consumer->page().client());

    // The restored URL is shown before the traversal runs, so wait for the document behind it to load.
    bool restored_view_loaded = false;
    bool restored_view_traversal_completed = false;
    restored_view->on_load_finish = [&](URL::URL const& url) {
        if (url == closed_tab_url)
            restored_view_loaded = true;
    };
    restored_view->on_browser_history_traversal_complete = [&] { restored_view_traversal_completed = true; };
    MUST(restored_view->restore_session_history_from_snapshot(move(closed_tab_history)));
    Core::EventLoop::current().spin_until([&] {
        return restored_view_loaded
            && restored_view->url() == closed_tab_url
            && restored_view_traversal_completed;
    });
    VERIFY(restored_view->traversable().session_history().current_entry().url == closed_tab_url);

    // Exercise the record of pages the client was given across popup detachment and close
    // acknowledgement, without pumping the event loop between those transitions.
    OwnPtr<WebView::HeadlessWebView> popup;
    bool popup_loaded = false;
    Web::PageId popup_page_id = 0;
    restored_view->on_new_web_view = [&](auto, auto, WebView::CanonicalTraversable& traversable) {
        popup_page_id = traversable.display_page()->id();
        popup = WebView::HeadlessWebView::create_child(*restored_view, traversable);
        popup->on_load_finish = [&](auto const&) { popup_loaded = true; };
        return popup->handle();
    };
    restored_view->run_javascript("window.open('about:blank')"_string);
    Core::EventLoop::current().spin_until([&] { return popup_loaded; });
    auto& client = restored_view->page().client();
    VERIFY(&popup->page().client() == &client);
    VERIFY(client.may_act_for_page(popup_page_id));
    VERIFY(!client.may_act_for_page(0));
    auto cookie_url = URL::Parser::basic_parse("https://example.com/"sv).release_value();
    HTTP::Cookie::ParsedCookie cookie { .name = "page-lifecycle"_string, .value = "preserved"_string };
    auto& cookie_jar = *client.session().cookie_jar;
    cookie_jar.set_cookie(cookie_url, cookie, HTTP::Cookie::Source::Http, {}, HTTP::Cookie::SameSiteContext::same_site());
    VERIFY(cookie_jar.get_named_cookie(cookie_url, cookie.name).has_value());
    auto& stub = static_cast<WebContentClientStub&>(client);
    auto new_tab_requests = app->new_tab_requests();
    stub.did_get_highlighted_source(popup_page_id, {});
    VERIFY(app->new_tab_requests() == ++new_tab_requests);
    VERIFY(stub.did_request_cookie(popup_page_id, {}, cookie_url, HTTP::Cookie::Source::Http).cookie().cookie == "page-lifecycle=preserved"sv);
    auto transport = MUST(IPC::Transport::create_paired());
    auto delete_cookies = [&] {
        auto request = make<Messages::WebContentClient::DidRequestDeleteAllCookies>(popup_page_id, cookie_url);
        request->set_request_id(1);
        request->set_reply_poster(IPC::ThreadSafeMessagePoster::create(*transport.local));
        VERIFY(!MUST(stub.handle(move(request))));
    };
    delete_cookies();
    VERIFY(!cookie_jar.get_named_cookie(cookie_url, cookie.name).has_value());
    cookie_jar.set_cookie(cookie_url, cookie, HTTP::Cookie::Source::Http, {}, HTTP::Cookie::SameSiteContext::same_site());
    client.page(popup_page_id)->set_detached_close_pending(true);
    popup.clear();
    VERIFY(!client.page(popup_page_id));
    // The page is gone, but messages sent while the client had it can still arrive, so the client may
    // still name it.
    VERIFY(client.may_act_for_page(popup_page_id));
    VERIFY(!client.may_act_for_page(0));
    delete_cookies();
    VERIFY(cookie_jar.get_named_cookie(cookie_url, cookie.name).has_value());
    VERIFY(stub.did_request_cookie(popup_page_id, {}, cookie_url, HTTP::Cookie::Source::Http).cookie().cookie.is_empty());
    stub.did_get_highlighted_source(popup_page_id, {});
    VERIFY(app->new_tab_requests() == new_tab_requests);
    static_cast<WebContentClientStub&>(client).did_close_browsing_context(popup_page_id);
    VERIFY(client.may_act_for_page(popup_page_id));
    VERIFY(!client.may_act_for_page(0));
    delete_cookies();
    VERIFY(cookie_jar.get_named_cookie(cookie_url, cookie.name).has_value());
    VERIFY(stub.did_request_cookie(popup_page_id, {}, cookie_url, HTTP::Cookie::Source::Http).cookie().cookie.is_empty());
    stub.did_get_highlighted_source(popup_page_id, {});
    VERIFY(app->new_tab_requests() == new_tab_requests);

    // Rejecting a popup must not authorize an ID that was never assigned to a page.
    Web::PageId rejected_page_id = 0;
    restored_view->on_new_web_view = [&](auto, auto, WebView::CanonicalTraversable& traversable) {
        rejected_page_id = traversable.display_page()->id();
        return String {};
    };
    auto rejected_popup = stub.did_request_new_web_view(restored_view->page().id(), Web::HTML::ActivateTab::No, {}, restored_view->traversable().id(), {}, true, {});
    VERIFY(!rejected_popup.new_page_id().has_value());
    VERIFY(rejected_page_id != 0);
    VERIFY(!client.may_act_for_page(rejected_page_id));
    restored_view->on_new_web_view = nullptr;

    // An initial page can read cookies before the UI adopts it into a view.
    {
        auto transport = TRY_OR_FAIL(IPC::Transport::create_paired());
        auto initial_page_id = app->allocate_page_id();
        auto initial_client = adopt_ref(*new WebView::WebContentClient(move(transport.local), client.session(), initial_page_id, app->allocate_ui_process_cross_process_id()));
        VERIFY(!initial_client->page(initial_page_id));
        auto& initial_stub = static_cast<WebContentClientStub&>(*initial_client);
        VERIFY(initial_stub.did_request_cookie(initial_page_id, {}, cookie_url, HTTP::Cookie::Source::Http).cookie().cookie == "page-lifecycle=preserved"sv);
    }

    // A reload from the browser's UI fires no navigate event.
    {
        auto reload_view = WebView::HeadlessWebView::create(restored_theme, { 800, 600 });
        auto reload_page_path = ByteString::formatted("{}/reload.html", test_config_directory);
        auto reload_page = TRY_OR_FAIL(Core::File::open(reload_page_path, Core::File::OpenMode::Write));
        TRY_OR_FAIL(reload_page->write_until_depleted("<script>navigation.onnavigate=()=>alert('navigate')</script>reload"sv.bytes()));
        reload_page->close();
        auto reload_url = URL::create_with_file_scheme(reload_page_path).release_value();
        size_t reload_url_loads_finished = 0;
        reload_view->on_load_finish = [&](URL::URL const& url) {
            if (url == reload_url)
                ++reload_url_loads_finished;
        };
        size_t navigate_events = 0;
        reload_view->on_request_alert = [&](auto const&, auto const&) {
            ++navigate_events;
            reload_view->alert_closed();
        };
        reload_view->load_from_browser_ui(reload_url);
        Core::EventLoop::current().spin_until([&] { return reload_url_loads_finished == 1; });
        reload_view->reload();
        Core::EventLoop::current().spin_until([&] { return reload_url_loads_finished == 2; });
        VERIFY(navigate_events == 0);

        // A reload by script does fire one.
        reload_view->run_javascript("location.reload()"_string);
        Core::EventLoop::current().spin_until([&] { return reload_url_loads_finished == 3; });
        VERIFY(navigate_events == 1);
    }

    // A navigation from the browser's UI that starts while another's document is being activated does not take that
    // document from it.
    {
        auto view = WebView::HeadlessWebView::create(restored_theme, { 800, 600 });
        auto write_page = [&](StringView name, StringView contents) -> ErrorOr<URL::URL> {
            auto path = ByteString::formatted("{}/{}", test_config_directory, name);
            auto file = TRY(Core::File::open(path, Core::File::OpenMode::Write));
            TRY(file->write_until_depleted(contents.bytes()));
            return URL::create_with_file_scheme(path).release_value();
        };
        auto slow_unload_url = TRY_OR_FAIL(write_page("slow-unload.html"sv, "<script>addEventListener('unload', () => { const end = performance.now() + 1000; while (performance.now() < end) {} });</script>"sv));
        auto activated_url = TRY_OR_FAIL(write_page("activated.html"sv, "activated"sv));
        auto newer_url = TRY_OR_FAIL(write_page("newer.html"sv, "newer"sv));
        Vector<URL::URL> loads_finished;
        view->on_load_finish = [&](URL::URL const& url) { loads_finished.append(url); };
        view->load_from_browser_ui(slow_unload_url);
        Core::EventLoop::current().spin_until([&] { return loads_finished.contains_slow(slow_unload_url); });

        // The displayed document is still unloading, after its successor's history job was found ready.
        view->load_from_browser_ui(activated_url);
        bool unloading = false;
        auto timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(300), [&] { unloading = true; });
        timer->start();
        Core::EventLoop::current().spin_until([&] { return unloading; });
        view->load_from_browser_ui(newer_url);
        Core::EventLoop::current().spin_until([&] { return loads_finished.contains_slow(newer_url); });
        VERIFY(view->url() == newer_url);
    }

    auto const& active_entry = restored_view->traversable().active_session_history_entry();
    VERIFY(active_entry);
    auto invalid_mode = static_cast<Web::HTML::ScrollRestorationMode>(to_underlying(Web::HTML::ScrollRestorationMode::Manual) + 1);
    stub.did_update_session_history_entry_scroll_restoration_mode(restored_view->page().id(), restored_view->traversable().id(), active_entry->identity(), invalid_mode);
    VERIFY(!client.is_open());

    outln("PASS: browser history traversal");
}

TEST_CASE(pending_history_input_does_not_override_a_new_navigation)
{
    Test::HeadlessTestEnvironment environment { "PendingHistoryInput"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    unsigned loads = 0;
    view->on_load_finish = [&](auto const&) { ++loads; };
    Core::EventLoop::current().spin_until([&] { return loads != 0; });

    for (auto page : { "data:text/html,first"sv, "data:text/html,second"sv }) {
        auto before = loads;
        view->load_from_browser_ui(URL::Parser::basic_parse(page).release_value());
        Core::EventLoop::current().spin_until([&] { return loads > before; });
    }
    VERIFY(!view->session_history_traversal_items(-1).is_empty());

    unsigned navigations = 0;
    view->on_before_browser_initiated_navigation = [&] { ++navigations; };
    bool mouse_finished = false;
    view->on_finish_handling_mouse_event = [&](auto const& event, auto result) {
        EXPECT_EQ(result, Web::EventResult::Dropped);
        if (event.type == Web::MouseEvent::Type::MouseUp)
            mouse_finished = true;
    };
    press_history_traversal_key(*view, Web::UIEvents::Key_Left);
    press_history_traversal_button(*view, Web::UIEvents::MouseButton::Backward);
    view->load_from_browser_ui(URL::Parser::basic_parse("data:text/html,new"sv).release_value());
    view->page().close();
    Core::EventLoop::current().spin_until([&] { return mouse_finished; });
    EXPECT_EQ(navigations, 1u);
}

TEST_CASE(dropped_wheel_step_zooms_only_while_the_page_is_open)
{
    Test::HeadlessTestEnvironment environment { "DroppedWheelStep"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    unsigned loads = 0;
    view->on_load_finish = [&](auto const&) { ++loads; };
    auto& loop = Core::EventLoop::current();
    loop.spin_until([&] { return loads == 1; });
    Test::PageServer server { [](StringView) { return Test::PageResponse {}; } };
    view->load_from_browser_ui(server.url("127.0.0.1"sv, "/"sv));
    loop.spin_until([&] { return loads == 2; });

    unsigned finished = 0;
    view->on_finish_handling_mouse_event = [&](auto const& event, auto result) {
        EXPECT_EQ(event.type, Web::MouseEvent::Type::MouseWheel);
        EXPECT_EQ(result, Web::EventResult::Dropped);
        ++finished;
    };
    Web::MouseEvent wheel {
        .type = Web::MouseEvent::Type::MouseWheel,
        .position = { 10, 10 },
        .screen_position = { 10, 10 },
        .modifiers = Web::UIEvents::Mod_PlatformCtrl,
        .wheel_delta_y = -1,
        .id = 1,
    };
    auto initial_zoom = view->zoom_level();
    view->enqueue_input_event(wheel.clone_without_browser_data());
    auto& client = static_cast<WebContentClientPageStub&>(view->page());
    client.did_forward_mouse_event_to_child_frame({}, wheel.clone_without_browser_data());
    EXPECT_EQ(finished, 1u);
    EXPECT(view->zoom_level() > initial_zoom);

    auto zoom = view->zoom_level();
    view->enqueue_input_event(move(wheel));
    view->page().close();
    loop.spin_until([&] { return finished == 2; });
    EXPECT_EQ(view->zoom_level(), zoom);
    EXPECT_EQ(app->settings().zoom_for_host("127.0.0.1"sv), zoom);
}

TEST_CASE(history_input_does_not_traverse_a_replacement_document_in_the_same_page)
{
    Test::HeadlessTestEnvironment environment { "ReplacedHistoryDocument"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    bool loaded = false;
    view->on_load_finish = [&](auto const&) { loaded = true; };
    Core::EventLoop::current().spin_until([&] { return loaded; });

    auto original = view->traversable().active_session_history_entry();
    auto document = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).document;
    document->set_host(view->page());
    auto replacement = WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({}, document));
    replacement->url = URL::Parser::basic_parse("https://replacement.example/"sv).release_value();

    unsigned navigations = 0;
    view->on_before_browser_initiated_navigation = [&] { ++navigations; };
    bool mouse_finished = false;
    view->on_finish_handling_mouse_event = [&](auto const& event, auto) {
        if (event.type == Web::MouseEvent::Type::MouseUp)
            mouse_finished = true;
    };
    press_history_traversal_key(*view, Web::UIEvents::Key_Right);
    press_history_traversal_button(*view, Web::UIEvents::MouseButton::Backward);
    view->traversable().set_active_session_history_entry(replacement);
    Core::EventLoop::current().spin_until([&] { return mouse_finished; });
    EXPECT_EQ(navigations, 0u);
    view->traversable().set_active_session_history_entry(original);
}

enum class FirstBack {
    Proceed,
    Cancel,
    FinishBeforeSecondReply,
};

static void test_consecutive_back_presses(bool use_mouse, FirstBack first_back = FirstBack::Proceed, StringView host_of_b = "127.0.0.1"sv)
{
    Test::HeadlessTestEnvironment environment { "ConsecutiveBack"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    bool waiting = false;
    Test::PageServer server { [&](StringView path) {
        if (path == "/wait"sv) {
            waiting = true;
            return Test::PageResponse { .hold = true };
        }
        if (path == "/c"sv) {
            return Test::PageResponse { .body = R"(<script>
                let presses = 0;
                onkeydown = onmouseup = () => {
                    if (++presses === 2) {
                        const request = new XMLHttpRequest();
                        request.open("GET", "/wait", false);
                        request.send();
                    }
                };
            </script>)"sv };
        }
        return Test::PageResponse { .body = path };
    } };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    unsigned loads = 0;
    view->on_load_finish = [&](auto const&) { ++loads; };
    auto& loop = Core::EventLoop::current();
    loop.spin_until([&] { return loads == 1; });
    for (auto path : { "/a"sv, "/b"sv, "/c"sv }) {
        auto before = loads;
        view->load_from_browser_ui(server.url(path == "/b"sv ? host_of_b : "127.0.0.1"sv, path));
        loop.spin_until([&] { return loads > before; });
    }

    unsigned prompts = 0;
    bool first_back_finished = false;
    unsigned mouse_downs = 0;
    if (first_back == FirstBack::Cancel) {
        view->run_javascript("onbeforeunload = event => event.preventDefault()"_string);
        view->on_request_before_unload = [&](auto const&, auto answer) { answer(++prompts == 2); };
        view->on_browser_history_traversal_complete = [&] { first_back_finished = true; };
    }
    view->on_finish_handling_mouse_event = [&](auto const& event, auto) {
        if (event.type == Web::MouseEvent::Type::MouseDown)
            ++mouse_downs;
    };

    auto destination = server.url("127.0.0.1"sv, first_back == FirstBack::Cancel ? "/b"sv : "/a"sv);
    bool destination_loaded = false;
    view->on_load_finish = [&](auto const& url) {
        if (url == destination)
            destination_loaded = true;
    };
    bool timed_out = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(5), [&] { timed_out = true; });
    timer->start();
    for (int i = 0; i < 2; ++i) {
        if (use_mouse)
            press_history_traversal_button(*view, Web::UIEvents::MouseButton::Backward);
        else
            press_history_traversal_key(*view, Web::UIEvents::Key_Left);
    }
    // The page can cancel the first Back before or after it handles the second press.
    // The second press can also come after the first Back is over, for B to handle.
    loop.spin_until([&] { return timed_out || destination_loaded || (waiting && (first_back_finished || view->traversable().effective_current_session_history_step_index() == 1)); });
    if (first_back != FirstBack::Proceed && use_mouse)
        loop.spin_until([&] { return timed_out || mouse_downs == 2; });
    server.send_held_responses();
    if (first_back == FirstBack::Cancel) {
        // The page must finish the synchronous request to run beforeunload. Hold its reply to the second press here.
        auto reply = view->page().client().wait_for_specific_endpoint_message_until<Messages::WebContentClient::DidFinishHandlingInputEvent>(MonotonicTime::now() + AK::Duration::from_seconds(5));
        VERIFY(reply);
        loop.spin_until([&] { return timed_out || first_back_finished; });
        EXPECT_EQ(prompts, 1u);
        EXPECT_EQ(view->traversable().effective_current_session_history_step_index(), 2u);
        auto& client = static_cast<WebContentClientPageStub&>(view->page());
        client.did_finish_handling_input_event(reply->event_id(), reply->event_result(), reply->scrolling_navigable_id());
    }
    if (first_back == FirstBack::FinishBeforeSecondReply && !destination_loaded) {
        NonnullRefPtr page_of_c { view->page() };
        auto reply = page_of_c->client().wait_for_specific_endpoint_message_until<Messages::WebContentClient::DidFinishHandlingInputEvent>(MonotonicTime::now() + AK::Duration::from_seconds(5));
        VERIFY(reply || !page_of_c->is_open());
        auto b = server.url(host_of_b, "/b"sv);
        loop.spin_until([&] { return timed_out || view->url() == b; });
        // A page that is closed can't reply anymore, so the view finishes the press by itself.
        if (reply && page_of_c->is_open())
            static_cast<WebContentClientPageStub&>(*page_of_c).did_finish_handling_input_event(reply->event_id(), reply->event_result(), reply->scrolling_navigable_id());
    }
    loop.spin_until([&] { return timed_out || destination_loaded; });
    EXPECT(!timed_out);
    EXPECT_EQ(view->url(), destination);
    if (first_back == FirstBack::Cancel)
        EXPECT_EQ(prompts, 2u);
}

TEST_CASE(consecutive_back_keys)
{
    test_consecutive_back_presses(false);
}

TEST_CASE(consecutive_back_mouse_buttons)
{
    test_consecutive_back_presses(true);
}

TEST_CASE(pending_back_key_after_finished_back)
{
    test_consecutive_back_presses(false, FirstBack::FinishBeforeSecondReply);
}

TEST_CASE(pending_back_mouse_button_after_finished_back)
{
    test_consecutive_back_presses(true, FirstBack::FinishBeforeSecondReply);
}

TEST_CASE(pending_back_key_after_finished_back_to_another_site)
{
    test_consecutive_back_presses(false, FirstBack::FinishBeforeSecondReply, "localhost"sv);
}

TEST_CASE(pending_back_mouse_button_after_finished_back_to_another_site)
{
    test_consecutive_back_presses(true, FirstBack::FinishBeforeSecondReply, "localhost"sv);
}

TEST_CASE(pending_back_key_after_canceled_back)
{
    test_consecutive_back_presses(false, FirstBack::Cancel);
}

TEST_CASE(pending_back_mouse_button_after_canceled_back)
{
    test_consecutive_back_presses(true, FirstBack::Cancel);
}

TEST_CASE(back_key_canceled_by_a_removed_frame)
{
    Test::HeadlessTestEnvironment environment { "CanceledBackInRemovedFrame"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    String parent;
    Test::PageServer server { [&](StringView path) {
        if (path == "/parent"sv)
            return Test::PageResponse { .body = parent.bytes_as_string_view() };
        return Test::PageResponse { .body = "<script>onkeydown = event => event.preventDefault();</script>"sv };
    } };
    parent = MUST(String::formatted(R"(<iframe src="{}" style="position:fixed;inset:0;border:0"></iframe>)", server.url("localhost"sv, "/child"sv)));
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    unsigned loads = 0;
    view->on_load_finish = [&](auto const&) { ++loads; };
    auto& loop = Core::EventLoop::current();
    loop.spin_until([&] { return loads == 1; });
    for (auto path : { "/first"sv, "/parent"sv }) {
        auto before = loads;
        view->load_from_browser_ui(server.url("127.0.0.1"sv, path));
        loop.spin_until([&] { return loads > before; });
    }

    auto& traversable = view->traversable();
    VERIFY(traversable.children().size() == 1);
    auto& child = *traversable.children().first();
    RefPtr child_page = traversable.page_hosting(child);
    VERIFY(child_page && &child_page->client() != &view->page().client());
    bool clicked = false;
    view->on_finish_handling_mouse_event = [&](auto const& event, auto) {
        if (event.type == Web::MouseEvent::Type::MouseUp)
            clicked = true;
    };
    press_history_traversal_button(*view, Web::UIEvents::MouseButton::Primary);
    loop.spin_until([&] { return clicked && traversable.focused_navigable_host() == child_page; });
    unsigned navigations = 0;
    view->on_before_browser_initiated_navigation = [&] { ++navigations; };
    press_history_traversal_key(*view, Web::UIEvents::Key_Left);
    auto reply = child_page->client().wait_for_specific_endpoint_message_until<Messages::WebContentClient::DidFinishHandlingInputEvent>(MonotonicTime::now() + AK::Duration::from_seconds(5));
    VERIFY(reply);
    EXPECT_EQ(reply->event_result(), Web::EventResult::Cancelled);

    view->run_javascript("document.querySelector('iframe').remove()"_string);
    loop.spin_until([&] { return !child_page->is_open(); });
    IGNORE_USE_IN_ESCAPING_LAMBDA bool finished = false;
    Core::deferred_invoke([&] { finished = true; });
    loop.spin_until([&] { return finished; });
    EXPECT_EQ(navigations, 0u);
    EXPECT_EQ(view->url(), server.url("127.0.0.1"sv, "/parent"sv));
}

TEST_CASE(back_key_canceled_by_a_frame_that_an_earlier_back_closes)
{
    Test::HeadlessTestEnvironment environment { "CanceledBackInReplacedFrame"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    String parent;
    bool hold = false;
    bool waiting = false;
    bool leaving = false;
    Test::PageServer server { [&](StringView path) {
        if (path == "/parent"sv)
            return Test::PageResponse { .body = parent.bytes_as_string_view() };
        if (path == "/second"sv && hold) {
            hold = false;
            waiting = true;
            return Test::PageResponse { .body = "<title>second</title>"sv, .hold = true };
        }
        if (path == "/leave"sv) {
            leaving = true;
            return Test::PageResponse { .hold = true };
        }
        return Test::PageResponse { .body = "<script>onkeydown = event => event.preventDefault();</script>"sv };
    } };
    parent = MUST(String::formatted(R"(<iframe src="{}" style="position:fixed;inset:0;border:0"></iframe><script>
        onpagehide = () => {{
            const request = new XMLHttpRequest();
            request.open("GET", "/leave", false);
            request.send();
        }};
    </script>)",
        server.url("localhost"sv, "/child"sv)));
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    unsigned loads = 0;
    view->on_load_finish = [&](auto const&) { ++loads; };
    auto& loop = Core::EventLoop::current();
    loop.spin_until([&] { return loads == 1; });
    for (auto path : { "/first"sv, "/second"sv, "/parent"sv }) {
        auto before = loads;
        view->load_from_browser_ui(server.url("127.0.0.1"sv, path));
        loop.spin_until([&] { return loads > before; });
    }

    auto& traversable = view->traversable();
    VERIFY(traversable.children().size() == 1);
    RefPtr child_page = traversable.page_hosting(*traversable.children().first());
    VERIFY(child_page && &child_page->client() != &view->page().client());
    bool clicked = false;
    view->on_finish_handling_mouse_event = [&](auto const& event, auto) {
        if (event.type == Web::MouseEvent::Type::MouseUp)
            clicked = true;
    };
    press_history_traversal_button(*view, Web::UIEvents::MouseButton::Primary);
    loop.spin_until([&] { return clicked && traversable.focused_navigable_host() == child_page; });

    unsigned navigations = 0;
    view->on_before_browser_initiated_navigation = [&] { ++navigations; };
    hold = true;
    view->traverse_the_history_by_delta(-1);
    loop.spin_until([&] { return waiting; });
    press_history_traversal_key(*view, Web::UIEvents::Key_Left);
    auto reply = child_page->client().wait_for_specific_endpoint_message_until<Messages::WebContentClient::DidFinishHandlingInputEvent>(MonotonicTime::now() + AK::Duration::from_seconds(5));
    VERIFY(reply);
    EXPECT_EQ(reply->event_result(), Web::EventResult::Cancelled);

    auto navigations_before_answer = navigations;
    server.send_held_responses();
    loop.spin_until([&] { return leaving; });
    server.send_held_responses();
    // The view finishes the lost press only after the frame's page has closed. Hold back the news of that until the next
    // document is active too, so that the press is finished on that document.
    VERIFY(view->page().client().wait_for_specific_endpoint_message_until<Messages::WebContentClient::DidChangeTitle>(MonotonicTime::now() + AK::Duration::from_seconds(5)));
    loop.spin_until([&] { return !child_page->is_open() && view->url() == server.url("127.0.0.1"sv, "/second"sv); });
    IGNORE_USE_IN_ESCAPING_LAMBDA bool finished = false;
    Core::deferred_invoke([&] { finished = true; });
    loop.spin_until([&] { return finished; });
    EXPECT_EQ(navigations, navigations_before_answer);
}

static void test_pending_back_after_intercepted_back(bool use_mouse)
{
    Test::HeadlessTestEnvironment environment { "PendingInterceptedBack"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    bool waiting = false;
    Test::PageServer server { [&](StringView path) {
        if (path == "/wait"sv) {
            waiting = true;
            return Test::PageResponse { .hold = true };
        }
        return Test::PageResponse { .body = R"(<script>
            for (let i = 1; i <= 3; ++i)
                history.pushState(null, "", "/" + i);
            navigation.onnavigate = event => event.intercept({ handler: async () => {} });
            let presses = 0;
            onkeydown = onmouseup = () => {
                if (++presses === 2) {
                    const request = new XMLHttpRequest();
                    request.open("GET", "/wait", false);
                    request.send();
                }
            };
        </script>)"sv };
    } };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& loop = Core::EventLoop::current();
    unsigned loads = 0;
    view->on_load_finish = [&](auto const&) { ++loads; };
    loop.spin_until([&] { return loads == 1; });
    view->load_from_browser_ui(server.url("127.0.0.1"sv, "/0"sv));
    auto& history = view->traversable();
    loop.spin_until([&] { return loads > 1 && history.session_history().current_used_step_index() == 3; });

    auto press_back = [&] {
        if (use_mouse)
            press_history_traversal_button(*view, Web::UIEvents::MouseButton::Backward);
        else
            press_history_traversal_key(*view, Web::UIEvents::Key_Left);
    };
    bool timed_out = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(5), [&] { timed_out = true; });
    timer->start();
    unsigned navigations = 0;
    view->on_before_browser_initiated_navigation = [&] { ++navigations; };
    unsigned mouse_downs = 0;
    view->on_finish_handling_mouse_event = [&](auto const& event, auto) {
        if (event.type == Web::MouseEvent::Type::MouseDown)
            ++mouse_downs;
    };
    press_back();
    loop.spin_until([&] { return timed_out || navigations == 1; });
    press_back();
    loop.spin_until([&] { return timed_out || (waiting && (!use_mouse || mouse_downs == 2)); });
    VERIFY(!timed_out);
    server.send_held_responses();
    auto& client = static_cast<WebContentClientPageStub&>(view->page());
    auto reply = view->page().client().wait_for_specific_endpoint_message_until<Messages::WebContentClient::DidFinishHandlingInputEvent>(MonotonicTime::now() + AK::Duration::from_seconds(5));
    VERIFY(reply);
    // The page intercepts the first Back, and then goes on with it in an operation of its own.
    loop.spin_until([&] { return timed_out || history.session_history().current_used_step_index() == 2; });
    client.did_finish_handling_input_event(reply->event_id(), reply->event_result(), reply->scrolling_navigable_id());
    EXPECT_EQ(navigations, 2u);
    loop.spin_until([&] { return timed_out || history.session_history().current_used_step_index() == 1; });
    EXPECT(!timed_out);
}

TEST_CASE(pending_back_key_after_intercepted_back)
{
    test_pending_back_after_intercepted_back(false);
}

TEST_CASE(pending_back_mouse_button_after_intercepted_back)
{
    test_pending_back_after_intercepted_back(true);
}

enum class InterveningAction {
    CompleteBack,
    GoForward,
};

static void test_pending_same_document_back(bool use_mouse, InterveningAction action)
{
    Test::HeadlessTestEnvironment environment { "PendingSameDocumentBack"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    bool waiting = false;
    Test::PageServer server { [&](StringView path) {
        if (path == "/wait"sv && action == InterveningAction::CompleteBack) {
            waiting = true;
            return Test::PageResponse { .hold = true };
        }
        return Test::PageResponse { .body = R"(<script>
            for (let i = 1; i <= 3; ++i)
                history.pushState(null, "", "/" + i);
            onpopstate = () => {
                onpopstate = null;
                const request = new XMLHttpRequest();
                request.open("GET", "/wait", false);
                request.send();
            };
        </script>)"sv };
    } };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& loop = Core::EventLoop::current();
    unsigned loads = 0;
    view->on_load_finish = [&](auto const&) { ++loads; };
    loop.spin_until([&] { return loads == 1; });
    view->load_from_browser_ui(server.url("127.0.0.1"sv, "/0"sv));
    auto& history = view->traversable();
    loop.spin_until([&] { return loads > 1 && history.session_history().current_used_step_index() == 3; });

    auto press_back = [&] {
        if (use_mouse)
            press_history_traversal_button(*view, Web::UIEvents::MouseButton::Backward);
        else
            press_history_traversal_key(*view, Web::UIEvents::Key_Left);
    };
    bool timed_out = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(5), [&] { timed_out = true; });
    timer->start();
    unsigned navigations = 0;
    bool first_back_completed = false;
    view->on_before_browser_initiated_navigation = [&] {
        if (++navigations == 2 && action == InterveningAction::CompleteBack)
            EXPECT(first_back_completed);
    };
    view->on_browser_history_traversal_complete = [&] { first_back_completed = true; };
    press_back();
    loop.spin_until([&] {
        return timed_out || (action == InterveningAction::CompleteBack ? waiting : history.effective_current_session_history_step_index() == 2);
    });
    VERIFY(history.browser_history_traversal_for_testing().has_value());
    bool released = false;
    if (use_mouse) {
        view->on_finish_handling_mouse_event = [&](auto const& event, auto) {
            if (event.type == Web::MouseEvent::Type::MouseUp)
                released = true;
        };
    } else {
        view->on_finish_handling_key_event = [&](auto const& event) { released = event.type == Web::KeyEvent::Type::KeyUp; };
    }
    press_back();
    if (action == InterveningAction::GoForward)
        view->traverse_the_history_by_delta(1);
    else
        server.send_held_responses();
    if (!use_mouse)
        view->enqueue_input_event(Web::KeyEvent { .type = Web::KeyEvent::Type::KeyUp, .key = Web::UIEvents::Key_Left });
    loop.spin_until([&] { return timed_out || released; });
    bool drained = false;
    history.append_history_queue_steps([&](auto promise) {
        drained = true;
        promise->resolve({});
    });
    loop.spin_until([&] { return timed_out || drained; });
    EXPECT(!timed_out);
    EXPECT_EQ(navigations, 2u);
    EXPECT_EQ(history.session_history().current_used_step_index(), action == InterveningAction::GoForward ? 3u : 1u);
}

TEST_CASE(pending_back_key_after_same_document_back)
{
    test_pending_same_document_back(false, InterveningAction::CompleteBack);
}

TEST_CASE(pending_back_mouse_button_after_same_document_back)
{
    test_pending_same_document_back(true, InterveningAction::CompleteBack);
}

TEST_CASE(pending_back_key_after_browser_forward)
{
    test_pending_same_document_back(false, InterveningAction::GoForward);
}

TEST_CASE(pending_back_mouse_button_after_browser_forward)
{
    test_pending_same_document_back(true, InterveningAction::GoForward);
}

namespace {

class CrashRecoveringApplication final : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(CrashRecoveringApplication)

public:
    explicit CrashRecoveringApplication(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions&, WebView::WebContentOptions& web_content_options) override
    {
        browser_options.headless_mode = WebView::HeadlessMode::Manual;
        browser_options.disable_sql_database = WebView::DisableSQLDatabase::Yes;
        web_content_options.is_test_mode = WebView::IsTestMode::Yes;
    }
};

// A tab that went from /a to /b to /c. While the server holds its answer to /wait, /c, or the frame in it, is unloading.
class UnloadingPageTest {
public:
    struct Options {
        StringView host_of_b { "127.0.0.1"sv };
        StringView event { "pagehide"sv };
        Optional<StringView> host_of_frame {};
        bool reloads_crashed_page { false };
        // Keeps the handler busy for a while, rather than until finish_unloading().
        bool unloads_on_its_own { false };
    };

    explicit UnloadingPageTest(Options options)
        : m_environment("UnloadingPage"sv)
        , m_app(create_application(options))
        , m_server([this](StringView path) { return respond(path); })
        , m_server_of_b([this](StringView path) { return respond(path); })
        , m_options(options)
    {
        auto steps = m_options.unloads_on_its_own
            ? R"(
                console.log("unloading");
                const start = performance.now();
                while (performance.now() - start < 500) { }
            )"sv
            : R"(
                const request = new XMLHttpRequest();
                request.open("GET", "/wait", false);
                request.send();
            )"sv;
        auto handler = MUST(String::formatted("<script>addEventListener('{}', () => {{ {} }});</script>", m_options.event, steps));
        if (m_options.host_of_frame.has_value()) {
            m_frame = move(handler);
            m_c = MUST(String::formatted("<title>c</title><iframe src='{}'></iframe>", m_server.url(*m_options.host_of_frame, "/frame"sv)));
        } else {
            m_c = MUST(String::formatted("<title>c</title>{}", handler));
        }

        auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
        m_view = WebView::HeadlessWebView::create(MUST(Gfx::load_system_theme(theme_path.string())), { 800, 600 });
        m_view->on_load_finish = [this](auto const&) { ++m_loads; };
        spin_until([&] { return m_loads == 1; });
        for (auto page : { 'a', 'b', 'c' }) {
            auto before = m_loads;
            m_view->load_from_browser_ui(url(page));
            spin_until([&] { return m_loads > before; });
        }
        m_view->on_console_message = [this](WebView::ConsoleOutput) { m_is_unloading = true; };
        m_view->start_sending_console_output(true, false);
    }

    WebView::HeadlessWebView& view() { return *m_view; }
    unsigned times_requested(char page) const { return m_requests[page - 'a']; }

    URL::URL url(char page) const
    {
        auto path = ByteString::formatted("/{}", page);
        return page == 'b' ? m_server_of_b.url(m_options.host_of_b, path) : m_server.url("127.0.0.1"sv, path);
    }

    void go_back_and_wait_until_unloading()
    {
        m_view->traverse_the_history_by_delta(-1);
        wait_until_unloading();
    }

    void wait_until_unloading()
    {
        spin_until([&] { return m_is_unloading; });
    }

    void finish_unloading() { m_server.send_held_responses(); }

    void hold_page_a() { m_holds_page_a = true; }
    void release_page_a()
    {
        m_holds_page_a = false;
        m_server.send_held_responses();
    }

    void spin_until(Function<bool()> condition)
    {
        bool timed_out = false;
        auto timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(10), [&] { timed_out = true; });
        timer->start();
        Core::EventLoop::current().spin_until([&] { return timed_out || condition(); });
        VERIFY(!timed_out);
    }

    void wait_until_traversals_are_over()
    {
        bool over = false;
        m_view->traversable().append_history_queue_steps([&](auto promise) {
            over = true;
            promise->resolve({});
        });
        spin_until([&] { return over; });
    }

    // The address, the page that runs script in the tab, and the history's current step all have to name the page.
    void expect_page(char page)
    {
        EXPECT_EQ(m_view->url(), url(page));
        m_page_in_tab = {};
        m_view->run_javascript("{ const request = new XMLHttpRequest(); request.open('GET', '/at' + location.pathname); request.send(); }"_string);
        spin_until([&] { return m_page_in_tab.has_value(); });
        EXPECT_EQ(*m_page_in_tab, page);
        if (page > 'c')
            return;
        // Step 0 is the initial about:blank, which the load of /a replaces.
        auto step = static_cast<size_t>(page - 'a');
        EXPECT_EQ(m_view->traversable().session_history().current_used_step_index(), step);
        EXPECT_EQ(m_view->can_navigate_back(), step > 0);
        EXPECT_EQ(m_view->can_navigate_forward(), step < 2);
    }

private:
    NonnullOwnPtr<Test::HeadlessApplication> create_application(Options const& options)
    {
        if (options.reloads_crashed_page)
            return MUST(m_environment.create_application<CrashRecoveringApplication>());
        return MUST(m_environment.create_application());
    }

    Test::PageResponse respond(StringView path)
    {
        if (path == "/wait"sv) {
            // Only the first unload waits.
            if (exchange(m_is_unloading, true))
                return { .body = ""sv };
            return { .hold = true };
        }
        if (path.starts_with("/at/"sv)) {
            m_page_in_tab = path[4];
            return { .body = ""sv };
        }
        if (path == "/frame"sv)
            return { .body = m_frame };
        if (path.length() == 2 && path[1] >= 'a' && path[1] <= 'd')
            ++m_requests[path[1] - 'a'];
        if (path == "/a"sv && m_holds_page_a)
            return { .body = "<title>page</title>"sv, .hold = true };
        return { .body = path == "/c"sv ? m_c.bytes_as_string_view() : "<title>page</title>"sv };
    }

    Test::HeadlessTestEnvironment m_environment;
    NonnullOwnPtr<Test::HeadlessApplication> m_app;
    Test::PageServer m_server;
    Test::PageServer m_server_of_b;
    Options m_options;
    String m_c;
    String m_frame;
    OwnPtr<WebView::HeadlessWebView> m_view;
    unsigned m_loads { 0 };
    Array<unsigned, 4> m_requests {};
    bool m_is_unloading { false };
    bool m_holds_page_a { false };
    Optional<char> m_page_in_tab;
};

}

static void test_back_while_unloading(UnloadingPageTest::Options options)
{
    UnloadingPageTest test { options };
    test.go_back_and_wait_until_unloading();
    test.view().traverse_the_history_by_delta(-1);
    test.finish_unloading();
    test.wait_until_traversals_are_over();
    test.expect_page('a');
}

TEST_CASE(back_while_a_page_is_unloading)
{
    test_back_while_unloading({});
}

TEST_CASE(back_while_a_page_runs_its_unload_handler)
{
    test_back_while_unloading({ .event = "unload"sv });
}

TEST_CASE(back_while_a_page_is_unloading_for_another_site)
{
    test_back_while_unloading({ .host_of_b = "localhost"sv });
}

TEST_CASE(back_while_a_frame_is_unloading)
{
    test_back_while_unloading({ .host_of_frame = "127.0.0.1"sv });
}

TEST_CASE(back_while_a_frame_is_unloading_for_another_site)
{
    test_back_while_unloading({ .host_of_b = "localhost"sv, .host_of_frame = "127.0.0.1"sv });
}

TEST_CASE(back_while_a_frame_of_another_site_is_unloading)
{
    test_back_while_unloading({ .host_of_frame = "localhost"sv });
}

TEST_CASE(forward_while_a_page_is_unloading)
{
    for (auto host_of_b : { "127.0.0.1"sv, "localhost"sv }) {
        UnloadingPageTest test { { .host_of_b = host_of_b } };
        test.go_back_and_wait_until_unloading();
        test.view().traverse_the_history_by_delta(1);
        test.finish_unloading();
        test.wait_until_traversals_are_over();
        test.expect_page('c');
    }
}

TEST_CASE(history_menu_while_a_page_is_unloading)
{
    UnloadingPageTest test { {} };
    auto first_step = test.view().traversable().session_history().used_steps().first();
    test.go_back_and_wait_until_unloading();
    test.view().traverse_the_history_to_step(first_step);
    test.finish_unloading();
    test.wait_until_traversals_are_over();
    test.expect_page('a');
}

TEST_CASE(traversals_after_waiting_ones_keep_their_order)
{
    for (auto host_of_b : { "127.0.0.1"sv, "localhost"sv }) {
        for (bool use_history_menu : { false, true }) {
            UnloadingPageTest test { { .host_of_b = host_of_b } };
            auto first_step = test.view().traversable().session_history().used_steps().first();
            auto requests_for_a = test.times_requested('a');
            test.hold_page_a();
            test.go_back_and_wait_until_unloading();
            test.view().traverse_the_history_by_delta(-1);
            test.view().traverse_the_history_by_delta(1);
            test.finish_unloading();
            test.spin_until([&] { return test.times_requested('a') > requests_for_a; });
            if (use_history_menu)
                test.view().traverse_the_history_to_step(first_step);
            else
                test.view().traverse_the_history_by_delta(-1);
            test.release_page_a();
            test.wait_until_traversals_are_over();
            test.expect_page('a');
        }
    }
}

TEST_CASE(more_backs_than_entries_while_a_page_is_unloading)
{
    for (auto host_of_b : { "127.0.0.1"sv, "localhost"sv }) {
        UnloadingPageTest test { { .host_of_b = host_of_b } };
        test.go_back_and_wait_until_unloading();
        for (int i = 0; i < 4; ++i)
            test.view().traverse_the_history_by_delta(-1);
        test.finish_unloading();
        test.wait_until_traversals_are_over();
        test.expect_page('a');
    }
}

TEST_CASE(stop_while_a_page_is_unloading)
{
    for (auto host_of_b : { "127.0.0.1"sv, "localhost"sv }) {
        for (auto backs : { 1, 2 }) {
            UnloadingPageTest test { { .host_of_b = host_of_b, .unloads_on_its_own = true } };
            auto requests_for_a = test.times_requested('a');
            test.go_back_and_wait_until_unloading();
            if (backs == 2)
                test.view().traverse_the_history_by_delta(-1);
            test.view().stop_loading();
            test.wait_until_traversals_are_over();
            test.expect_page('b');
            EXPECT_EQ(test.times_requested('a'), requests_for_a);
        }
    }
}

TEST_CASE(navigation_while_a_back_waits_for_a_page_to_unload)
{
    for (auto host_of_b : { "127.0.0.1"sv, "localhost"sv }) {
        UnloadingPageTest test { { .host_of_b = host_of_b } };
        auto requests_for_a = test.times_requested('a');
        test.go_back_and_wait_until_unloading();
        test.view().traverse_the_history_by_delta(-1);
        test.view().load_from_browser_ui(test.url('d'));
        test.finish_unloading();
        test.spin_until([&] { return test.times_requested('d') == 1; });
        test.spin_until([&] { return !test.view().traversable().has_uncommitted_navigation(); });
        test.wait_until_traversals_are_over();
        test.expect_page('d');
        EXPECT_EQ(test.times_requested('a'), requests_for_a);
    }
}

TEST_CASE(back_after_a_navigation_while_a_page_is_unloading)
{
    for (auto host_of_b : { "127.0.0.1"sv, "localhost"sv }) {
        for (auto host_of_frame : { Optional<StringView> {}, Optional<StringView> { "127.0.0.1"sv } }) {
            // There's no page 5 steps back, so the tab stays on /b.
            for (auto delta : { -1, -5 }) {
                UnloadingPageTest test { { .host_of_b = host_of_b, .host_of_frame = host_of_frame } };
                test.go_back_and_wait_until_unloading();
                test.view().load_from_browser_ui(test.url('d'));
                test.view().traverse_the_history_by_delta(delta);
                test.finish_unloading();
                test.wait_until_traversals_are_over();
                test.spin_until([&] { return !test.view().traversable().has_uncommitted_navigation(); });
                test.wait_until_traversals_are_over();
                test.expect_page(delta == -1 ? 'a' : 'b');
                // A navigation can't begin while the tab changes processes, so the traversal cancels it before that.
                if (host_of_b == "localhost"sv)
                    EXPECT_EQ(test.times_requested('d'), 0u);
            }
        }
    }
}

TEST_CASE(back_before_a_navigation_is_finalized)
{
    for (auto host_of_b : { "127.0.0.1"sv, "localhost"sv }) {
        // There's no page 5 steps back, so the tab stays on /c.
        for (auto delta : { -1, -5 }) {
            UnloadingPageTest test { { .host_of_b = host_of_b, .unloads_on_its_own = true } };
            auto& traversable = test.view().traversable();
            RefPtr<Core::Promise<Empty>> earlier_steps;
            traversable.append_history_queue_steps([&](auto promise) { earlier_steps = move(promise); });
            test.spin_until([&] { return !!earlier_steps; });

            test.view().load_from_browser_ui(test.url('d'));
            test.view().traverse_the_history_by_delta(delta);
            test.spin_until([&] { return !!traversable.navigation_being_finalized(); });
            earlier_steps->resolve({});
            test.wait_until_traversals_are_over();
            test.expect_page(delta == -1 ? 'b' : 'c');
        }
    }
}

TEST_CASE(crash_while_a_back_waits_for_a_page_to_unload)
{
    UnloadingPageTest test { { .reloads_crashed_page = true } };
    test.go_back_and_wait_until_unloading();
    test.view().traverse_the_history_by_delta(-1);
    MUST(Core::System::kill(test.view().page().client().pid(), SIGKILL));
    test.spin_until([&] { return test.view().url() == test.url('b'); });
    test.wait_until_traversals_are_over();
    test.expect_page('b');
    test.view().traverse_the_history_by_delta(-1);
    test.wait_until_traversals_are_over();
    test.expect_page('a');
}

TEST_CASE(close_while_a_back_waits_for_a_page_to_unload)
{
    UnloadingPageTest test { {} };
    bool closed = false;
    test.view().on_close = [&] { closed = true; };
    test.go_back_and_wait_until_unloading();
    test.view().traverse_the_history_by_delta(-1);
    test.view().traversable().definitely_close_top_level_traversable(false);
    // The page never finishes unloading. Send a check, and then time it out.
    WebView::ResponsivenessWatch::check();
    WebView::ResponsivenessWatch::check();
    test.spin_until([&] { return closed; });
}

TEST_CASE(backs_within_a_few_milliseconds)
{
    for (auto host_of_b : { "127.0.0.1"sv, "localhost"sv }) {
        for (int milliseconds : { 0, 1, 2, 4 }) {
            UnloadingPageTest test { { .host_of_b = host_of_b, .event = "none"sv } };
            for (int i = 0; i < 2; ++i) {
                test.view().traverse_the_history_by_delta(-1);
                bool elapsed = false;
                auto timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(milliseconds), [&] { elapsed = true; });
                timer->start();
                test.spin_until([&] { return elapsed; });
            }
            test.wait_until_traversals_are_over();
            test.expect_page('a');
        }
    }
}

TEST_CASE(back_key_while_a_page_is_unloading)
{
    for (auto host_of_b : { "127.0.0.1"sv, "localhost"sv }) {
        UnloadingPageTest test { { .host_of_b = host_of_b } };
        for (int i = 0; i < 2; ++i)
            press_history_traversal_key(test.view(), Web::UIEvents::Key_Left);
        test.wait_until_unloading();
        test.finish_unloading();
        test.spin_until([&] { return test.view().traversable().session_history().current_used_step_index() == 0; });
        test.wait_until_traversals_are_over();
        test.expect_page('a');
    }
}

TEST_CASE(stop_before_the_page_answers_a_back_key)
{
    UnloadingPageTest test { { .event = "keydown"sv } };
    press_history_traversal_key(test.view(), Web::UIEvents::Key_Left);
    test.wait_until_unloading();
    test.view().stop_loading();
    test.finish_unloading();

    // The page answers its input in order.
    bool answered = false;
    test.view().on_finish_handling_key_event = [&](auto const&) { answered = true; };
    test.view().enqueue_input_event(Web::KeyEvent {
        .type = Web::KeyEvent::Type::KeyUp,
        .key = Web::UIEvents::Key_A,
        .modifiers = Web::UIEvents::Mod_None,
        .code_point = 'a',
        .browser_data = nullptr,
    });
    test.spin_until([&] { return answered; });
    test.wait_until_traversals_are_over();
    test.expect_page('c');

    press_history_traversal_key(test.view(), Web::UIEvents::Key_Left);
    test.spin_until([&] { return test.view().url() == test.url('b'); });
    test.wait_until_traversals_are_over();
    test.expect_page('b');
}
