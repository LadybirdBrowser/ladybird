/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/AnyOf.h>
#include <AK/LexicalPath.h>
#include <AK/StringBuilder.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Promise.h>
#include <LibCore/Timer.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/FileAPI/SerializedBlobURLEntry.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/UIEvents/MouseButton.h>
#include <LibWebCommon/WebView/ConsoleOutput.h>
#include <LibWebView/Application.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/CanonicalNavigation.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/SingleWordHostLookup.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace {

class TestApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(TestApplication)

public:
    explicit TestApplication(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }

    // A headless view reports an external URL handoff with an error dialog.
    virtual void display_error_dialog(StringView error_message) const override { m_error_dialogs.append(MUST(String::from_utf8(error_message))); }

    bool has_error_dialog_containing(StringView text) const
    {
        return any_of(m_error_dialogs, [&](auto const& message) { return message.contains(text); });
    }

private:
    mutable Vector<String> m_error_dialogs;
};

class TestFixture {
public:
    explicit TestFixture(StringView name)
        : m_environment(name)
        , m_application(MUST(m_environment.create_application<TestApplication>()))
        , m_theme(MUST(Gfx::load_system_theme(LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv).string())))
    {
    }

    NonnullOwnPtr<WebView::HeadlessWebView> create_view() const { return WebView::HeadlessWebView::create(m_theme, { 800, 600 }); }

    TestApplication& application() { return *m_application; }

private:
    Test::HeadlessTestEnvironment m_environment;
    NonnullOwnPtr<TestApplication> m_application;
    Core::AnonymousBuffer m_theme;
};

void spin_until(StringView what, Function<bool()> condition)
{
    auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(30), [] { });
    deadline->start();
    Core::EventLoop::current().spin_until([&] { return condition() || !deadline->is_active(); });
    if (!condition()) {
        warnln("FAIL: {} did not happen within 30 seconds", what);
        VERIFY_NOT_REACHED();
    }
}

void load_page(WebView::HeadlessWebView& view, URL::URL const& url)
{
    IGNORE_USE_IN_ESCAPING_LAMBDA bool loaded = false;
    view.on_load_finish = [&](URL::URL const& loaded_url) { loaded |= loaded_url == url; };
    view.load_from_browser_ui(url);
    spin_until("the page load"sv, [&] { return loaded; });
    view.on_load_finish = nullptr;
}

void mouse_down(WebView::ViewImplementation& view, Web::DevicePixelPoint position)
{
    view.enqueue_input_event(Web::MouseEvent {
        .type = Web::MouseEvent::Type::MouseDown,
        .position = position,
        .screen_position = position,
        .button = Web::UIEvents::MouseButton::Primary,
        .buttons = Web::UIEvents::MouseButton::Primary,
        .click_count = 1,
        .browser_data = nullptr,
    });
    view.enqueue_input_event(Web::MouseEvent {
        .type = Web::MouseEvent::Type::MouseUp,
        .position = position,
        .screen_position = position,
        .button = Web::UIEvents::MouseButton::Primary,
        .click_count = 1,
        .browser_data = nullptr,
    });
}

Optional<Utf16String> uncommitted_navigation_id(WebView::HeadlessWebView& view)
{
    if (auto navigation = view.traversable().uncommitted_navigation())
        return navigation->navigation_id;
    return {};
}

// The page starts a navigation to web+test:<scheme_data> on a mouse press, alerts, and runs end_of_task later in the same task.
ByteString external_navigation_page(StringView scheme_data, StringView end_of_task)
{
    StringBuilder builder;
    builder.append(R"html(<!DOCTYPE html>
<div style="position:fixed;left:0;top:0;width:800px;height:600px"></div>
<script>
document.querySelector("div").onmousedown = () => {
    location.href = "web+test:)html"sv);
    builder.append(scheme_data);
    builder.append(R"html(";
    alert();
    )html"sv);
    builder.append(end_of_task);
    builder.append(R"html(
};
</script>)html"sv);
    return builder.to_byte_string();
}

// The press gives the page one request for an external URL, and the page's task ends once the UI process has seen it.
void press_to_start_external_navigation(Test::PageServer& server, WebView::HeadlessWebView& view)
{
    load_page(view, server.url("127.0.0.1"sv, "/page"sv));
    IGNORE_USE_IN_ESCAPING_LAMBDA bool alerted = false;
    view.on_request_alert = [&](auto const&, auto const&) { alerted = true; };
    mouse_down(view, { 400, 300 });
    spin_until("the page's alert"sv, [&] { return alerted; });
    view.on_request_alert = nullptr;
    EXPECT(uncommitted_navigation_id(view).has_value());
    view.alert_closed();
}

}

TEST_CASE(a_navigation_stopped_in_the_task_that_starts_it_hands_nothing_off)
{
    TestFixture fixture { "TestNavigationStopExternalStop"sv };
    auto page = external_navigation_page("stopped"sv, "window.stop();"sv);
    Test::PageServer server { [&](StringView) { return Test::PageResponse { .body = page }; } };
    auto view = fixture.create_view();
    press_to_start_external_navigation(server, *view);

    // A handoff comes before the navigation stops being uncommitted.
    spin_until("the navigation's end"sv, [&] { return !uncommitted_navigation_id(*view).has_value(); });
    if (fixture.application().has_error_dialog_containing("web+test:stopped"sv)) {
        warnln("FAIL: a navigation stopped in the task that started it was handed off");
        VERIFY_NOT_REACHED();
    }
}

TEST_CASE(a_navigation_replaced_in_the_task_that_starts_it_hands_nothing_off)
{
    TestFixture fixture { "TestNavigationStopExternalReplacement"sv };
    auto page = external_navigation_page("replaced"sv, "location.href = \"web+test:replacement\";"sv);
    Test::PageServer server { [&](StringView) { return Test::PageResponse { .body = page }; } };
    auto view = fixture.create_view();
    press_to_start_external_navigation(server, *view);

    spin_until("the replacement's handoff"sv, [&] { return fixture.application().has_error_dialog_containing("web+test:replacement"sv); });
    if (fixture.application().has_error_dialog_containing("web+test:replaced"sv)) {
        warnln("FAIL: a navigation replaced in the task that started it was handed off");
        VERIFY_NOT_REACHED();
    }
}

TEST_CASE(a_stop_for_a_navigation_that_another_replaced_leaves_the_other)
{
    TestFixture fixture { "TestNavigationStopLateStop"sv };
    Test::PageServer server { [&](StringView path) { return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = path != "/page"sv }; } };
    auto view = fixture.create_view();
    auto page_url = server.url("127.0.0.1"sv, "/page"sv);
    load_page(*view, page_url);

    auto& page = view->page();
    auto navigable_id = view->traversable().id();
    auto& stub = static_cast<WebContentClientStub&>(page.client());

    view->load_from_browser_ui(server.url("127.0.0.1"sv, "/first"sv));
    spin_until("the first navigation's start"sv, [&] { return uncommitted_navigation_id(*view).has_value(); });
    auto first_navigation_id = uncommitted_navigation_id(*view).release_value();

    view->load_from_browser_ui(server.url("127.0.0.1"sv, "/second"sv));
    spin_until("the second navigation's start"sv, [&] {
        auto navigation_id = uncommitted_navigation_id(*view);
        return navigation_id.has_value() && *navigation_id != first_navigation_id;
    });
    auto second_navigation_id = uncommitted_navigation_id(*view);

    // The page stopped the first navigation before it heard of the second.
    stub.did_stop_navigation(page.id(), navigable_id, first_navigation_id);
    EXPECT_EQ(uncommitted_navigation_id(*view), second_navigation_id);

    // A page that does not host the navigable's active document does not stop its navigation.
    auto other_view = fixture.create_view();
    load_page(*other_view, page_url);
    static_cast<WebContentClientStub&>(other_view->page().client()).did_stop_navigation(other_view->page().id(), navigable_id, *second_navigation_id);
    EXPECT_EQ(uncommitted_navigation_id(*view), second_navigation_id);

    stub.did_stop_navigation(page.id(), navigable_id, *second_navigation_id);
    EXPECT(!uncommitted_navigation_id(*view).has_value());
    EXPECT(!view->is_loading());
    EXPECT_EQ(view->url(), page_url);
}

TEST_CASE(a_stop_while_the_response_is_awaited_ends_the_navigation)
{
    TestFixture fixture { "TestNavigationStopAwaitedResponse"sv };
    IGNORE_USE_IN_ESCAPING_LAMBDA bool requested = false;
    Test::PageServer server { [&](StringView path) {
        requested |= path == "/held"sv;
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = path == "/held"sv };
    } };
    auto view = fixture.create_view();
    auto page_url = server.url("127.0.0.1"sv, "/page"sv);
    load_page(*view, page_url);

    view->run_javascript(MUST(String::formatted("location.href = '{}'", server.url("127.0.0.1"sv, "/held"sv))));
    spin_until("the navigation's request"sv, [&] { return requested; });
    view->run_javascript("window.stop()"_string);
    spin_until("the end of the stopped navigation"sv, [&] { return !uncommitted_navigation_id(*view).has_value(); });

    spin_until("the request's cancellation"sv, [&] { return server.held_requests_were_cancelled(); });
    EXPECT_EQ(view->url(), page_url);
}

namespace {

enum class StopFrom : u8 {
    Script,
    ScriptInTheTaskThatTraverses,
    Toolbar,
};

// Traverses back to an entry whose document is fetched again, and stops while the response is awaited.
void expect_stop_during_a_traversal(StringView name, StopFrom stop_from, bool expect_traversal)
{
    TestFixture fixture { name };
    IGNORE_USE_IN_ESCAPING_LAMBDA size_t first_page_requests = 0;
    IGNORE_USE_IN_ESCAPING_LAMBDA bool hold_first_page = false;
    Test::PageServer server { [&](StringView path) {
        if (path == "/first"sv)
            ++first_page_requests;
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = path == "/first"sv && hold_first_page };
    } };
    auto view = fixture.create_view();
    auto first_url = server.url("127.0.0.1"sv, "/first"sv);
    auto second_url = server.url("127.0.0.1"sv, "/second"sv);
    load_page(*view, first_url);
    load_page(*view, second_url);

    hold_first_page = true;
    auto requests_before_traversal = first_page_requests;
    switch (stop_from) {
    case StopFrom::Script:
        view->run_javascript("history.back()"_string);
        spin_until("the traversal's fetch"sv, [&] { return first_page_requests > requests_before_traversal; });
        view->run_javascript("window.stop(); document.title = 'stopped'"_string);
        break;
    case StopFrom::ScriptInTheTaskThatTraverses:
        view->run_javascript("history.back(); window.stop(); document.title = 'stopped'"_string);
        spin_until("the traversal's fetch"sv, [&] { return first_page_requests > requests_before_traversal; });
        break;
    case StopFrom::Toolbar:
        view->traverse_the_history_by_delta(-1);
        spin_until("the traversal's fetch"sv, [&] { return first_page_requests > requests_before_traversal; });
        view->stop_loading();
        break;
    }

    if (!expect_traversal) {
        spin_until("the request's cancellation"sv, [&] { return server.held_requests_were_cancelled(); });
        EXPECT_EQ(view->url(), second_url);
        return;
    }

    // The page reports its stop before the title it sets after it.
    spin_until("the page's stop"sv, [&] { return view->title() == "stopped"_utf16; });
    server.send_held_responses();
    spin_until("the traversal"sv, [&] { return view->url() == first_url; });
}

}

TEST_CASE(a_stop_from_script_leaves_a_traversal_pending)
{
    expect_stop_during_a_traversal("TestNavigationStopScriptTraversal"sv, StopFrom::Script, true);
    expect_stop_during_a_traversal("TestNavigationStopScriptTraversalSameTask"sv, StopFrom::ScriptInTheTaskThatTraverses, true);
}

TEST_CASE(a_stop_from_the_toolbar_abandons_a_traversal)
{
    expect_stop_during_a_traversal("TestNavigationStopToolbarTraversal"sv, StopFrom::Toolbar, false);
}

TEST_CASE(a_browser_navigation_during_a_cross_site_handoff_preserves_the_intermediate_entry)
{
    TestFixture fixture { "TestBrowserNavigationDuringHandoff"sv };
    Test::PageServer server { [](StringView path) {
        if (path == "/a"sv)
            return Test::PageResponse { .body = R"(<script>onpagehide = () => console.log("leaving A");</script>)"sv };
        return Test::PageResponse { .body = "<title>B</title>"sv };
    } };
    auto view = fixture.create_view();
    auto a = server.url("127.0.0.1"sv, "/a"sv);
    auto b = server.url("localhost"sv, "/b"sv);
    load_page(*view, a);

    // The old page sends its pagehide message before acknowledging the unload on the same connection.
    IGNORE_USE_IN_ESCAPING_LAMBDA bool requested_a = false;
    view->on_console_message = [&](WebView::ConsoleOutput output) {
        auto const* log = output.output.get_pointer<WebView::ConsoleLog>();
        if (requested_a || !log || log->arguments.size() != 1 || !log->arguments[0].is_string() || log->arguments[0].as_string() != "leaving A"sv)
            return;
        EXPECT(view->traversable().active_document().unload_counter() > 0);
        requested_a = true;
        view->load_from_browser_ui(a);
    };
    view->start_sending_console_output(true, false);
    IGNORE_USE_IN_ESCAPING_LAMBDA bool loaded_a_again = false;
    view->on_load_finish = [&](auto const& url) { loaded_a_again |= requested_a && url == a; };
    view->load_from_browser_ui(b);
    spin_until("A loading again"sv, [&] { return loaded_a_again; });
    view->on_console_message = nullptr;

    IGNORE_USE_IN_ESCAPING_LAMBDA bool went_back_to_b = false;
    view->on_load_finish = [&](auto const& url) { went_back_to_b |= url == b; };
    view->traverse_the_history_by_delta(-1);
    spin_until("Back reaching B"sv, [&] { return went_back_to_b; });
    view->on_load_finish = nullptr;
}

TEST_CASE(a_browser_navigation_survives_an_earlier_commit_in_the_same_page)
{
    TestFixture fixture { "TestNavigationDuringCommit"sv };
    Test::PageServer server { [](StringView path) {
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = path == "/held"sv };
    } };
    auto destination = server.url("127.0.0.1"sv, "/held"sv);
    for (auto const& intermediate : { URL::about_blank(), server.url("127.0.0.1"sv, "/intermediate"sv) }) {
        auto view = fixture.create_view();
        auto& traversable = view->traversable();
        RefPtr<Core::Promise<Empty>> resume_history;
        traversable.append_history_queue_steps([&](auto done) { resume_history = move(done); });
        spin_until("the history queue pausing"sv, [&] { return !!resume_history; });

        IGNORE_USE_IN_ESCAPING_LAMBDA Vector<URL::URL> commits;
        view->on_top_level_navigation_commit = [&] { commits.append(traversable.active_document().creation_url()); };
        view->load_from_browser_ui(intermediate);
        spin_until("the first navigation being finalized"sv, [&] { return traversable.navigation_being_finalized(); });
        view->load_from_browser_ui(destination);
        spin_until("the second request"sv, [&] { return !server.held_requests_were_cancelled(); });

        resume_history->resolve({});
        spin_until("the first commit"sv, [&] { return !commits.is_empty(); });
        server.send_held_responses();
        spin_until("both navigations ending"sv, [&] {
            return !traversable.ongoing_navigation_id().has_value() && !traversable.navigation_being_finalized();
        });
        view->on_top_level_navigation_commit = nullptr;
        EXPECT_EQ(commits, (Vector { intermediate, destination }));
    }
}

TEST_CASE(a_browser_navigation_before_a_cross_site_handoff_continues_after_it)
{
    TestFixture fixture { "TestBrowserNavigationBeforeHandoff"sv };
    Test::PageServer server { [](StringView) { return Test::PageResponse { .body = "<!DOCTYPE html>"sv }; } };
    auto view = fixture.create_view();
    auto a = server.url("127.0.0.1"sv, "/a"sv);
    auto b = server.url("localhost"sv, "/b"sv);
    load_page(*view, a);
    auto step_of_a = view->traversable().session_history().current_step();

    IGNORE_USE_IN_ESCAPING_LAMBDA Vector<URL::URL> activated_urls;
    view->on_top_level_navigation_commit = [&] { activated_urls.append(view->traversable().active_document().creation_url()); };
    view->load_from_browser_ui(b);

    // The page hosting B has yet to answer the job that hands the navigable over to it.
    spin_until("B being finalized"sv, [&] { return view->traversable().navigation_being_finalized(); });
    EXPECT(!view->traversable().is_being_handed_over());
    view->load_from_browser_ui(a);

    spin_until("both navigations ending"sv, [&] {
        return !view->traversable().ongoing_navigation_id().has_value() && !view->traversable().navigation_being_finalized();
    });
    view->on_top_level_navigation_commit = nullptr;

    EXPECT_EQ(activated_urls, (Vector { b, a }));
    EXPECT_EQ(view->traversable().session_history().current_step(), step_of_a + 1);
}

TEST_CASE(a_navigation_waiting_for_a_handoff_keeps_its_revoked_blob)
{
    TestFixture fixture { "TestBlobNavigationDuringHandoff"sv };
    Test::PageServer server { [](StringView path) {
        if (path == "/a"sv)
            return Test::PageResponse { .body = R"(<script>onpagehide = () => console.log("leaving A");</script>)"sv };
        return Test::PageResponse { .body = "<title>B</title>"sv };
    } };
    auto view = fixture.create_view();
    load_page(*view, server.url("127.0.0.1"sv, "/a"sv));

    auto& store = *view->session().blob_url_store;
    auto body = "<title>Blob</title>"sv;
    auto data = MUST(Core::AnonymousBuffer::create_with_size(body.length()));
    body.bytes().copy_to(Bytes { data.data<u8>(), data.size() });
    auto origin = URL::Parser::basic_parse("http://a.test/"sv)->origin();
    auto [url_in_store, token] = store.add_an_entry({ .object = Web::FileAPI::SerializedBlobURLEntry::Blob { .token = 0, .type = "text/html"_string, .data = move(data) }, .origin = origin, .environment_policy_container = {} }, origin, WeakPtr<WebView::WebContentClient> {});
    auto url = URL::Parser::basic_parse(url_in_store.to_utf8()).release_value();
    url.set_blob_url_entry(URL::BlobURLEntry { .object = URL::BlobURLEntry::Blob { .token = token, .object = nullptr }, .environment = { .origin = origin } });

    // The caller's handle is the last one on the entry, and is dropped once the navigation is waiting.
    auto handle = WebView::BlobURLHandle::for_url(&store, url);
    store.remove_entries_added_by({ url_in_store }, WeakPtr<WebView::WebContentClient> {});

    IGNORE_USE_IN_ESCAPING_LAMBDA bool started = false;
    view->on_console_message = [&](WebView::ConsoleOutput output) {
        auto const* log = output.output.get_pointer<WebView::ConsoleLog>();
        if (started || !log || log->arguments.size() != 1 || !log->arguments[0].is_string() || log->arguments[0].as_string() != "leaving A"sv)
            return;
        EXPECT(view->traversable().is_being_handed_over());
        started = true;
        view->load(view->traversable().prepare_navigation(url));
        handle = {};
    };
    view->start_sending_console_output(true, false);
    view->load_from_browser_ui(server.url("localhost"sv, "/b"sv));
    spin_until("the blob loading"sv, [&] { return view->title() == "Blob"sv; });
    view->on_console_message = nullptr;
}

TEST_CASE(a_stop_during_a_cross_site_handoff_cancels_a_waiting_browser_navigation)
{
    TestFixture fixture { "TestStopDuringHandoff"sv };
    IGNORE_USE_IN_ESCAPING_LAMBDA size_t requests_for_c = 0;
    Test::PageServer server { [&](StringView path) {
        if (path == "/a"sv)
            return Test::PageResponse { .body = R"(<script>onpagehide = () => console.log("leaving A");</script>)"sv };
        if (path == "/c"sv)
            ++requests_for_c;
        return Test::PageResponse { .body = "<title>B</title>"sv };
    } };
    auto view = fixture.create_view();
    auto a = server.url("127.0.0.1"sv, "/a"sv);
    auto b = server.url("localhost"sv, "/b"sv);
    auto c = server.url("127.0.0.1"sv, "/c"sv);
    load_page(*view, a);

    IGNORE_USE_IN_ESCAPING_LAMBDA bool stopped = false;
    view->on_console_message = [&](WebView::ConsoleOutput output) {
        auto const* log = output.output.get_pointer<WebView::ConsoleLog>();
        if (stopped || !log || log->arguments.size() != 1 || !log->arguments[0].is_string() || log->arguments[0].as_string() != "leaving A"sv)
            return;
        EXPECT(view->traversable().is_being_handed_over());
        view->load_from_browser_ui(c);
        view->stop_loading();
        stopped = true;
    };
    view->start_sending_console_output(true, false);
    view->load_from_browser_ui(b);
    spin_until("the handoff to B ending"sv, [&] { return stopped && !view->traversable().is_being_handed_over(); });
    view->on_console_message = nullptr;

    EXPECT(!view->traversable().has_uncommitted_navigation());
    EXPECT_EQ(view->traversable().active_document().creation_url(), b);
    EXPECT_EQ(requests_for_c, 0u);
}

TEST_CASE(a_stop_during_a_cross_site_handoff_cancels_a_browser_navigation_started_before_it)
{
    TestFixture fixture { "TestStopDuringHandoffAfterEarlierNavigation"sv };
    IGNORE_USE_IN_ESCAPING_LAMBDA size_t requests_for_c = 0;
    Test::PageServer server { [&](StringView path) {
        if (path == "/a"sv)
            return Test::PageResponse { .body = R"(<script>onpagehide = () => console.log("leaving A");</script>)"sv };
        if (path == "/c"sv)
            ++requests_for_c;
        return Test::PageResponse { .body = "<title>B</title>"sv };
    } };
    auto view = fixture.create_view();
    auto a = server.url("127.0.0.1"sv, "/a"sv);
    auto b = server.url("localhost"sv, "/b"sv);
    auto c = server.url("127.0.0.1"sv, "/c"sv);
    load_page(*view, a);

    IGNORE_USE_IN_ESCAPING_LAMBDA bool stopped = false;
    view->on_console_message = [&](WebView::ConsoleOutput output) {
        auto const* log = output.output.get_pointer<WebView::ConsoleLog>();
        if (stopped || !log || log->arguments.size() != 1 || !log->arguments[0].is_string() || log->arguments[0].as_string() != "leaving A"sv)
            return;
        EXPECT(view->traversable().active_document().unload_counter() > 0);
        view->stop_loading();
        stopped = true;
    };
    view->start_sending_console_output(true, false);
    view->load_from_browser_ui(b);

    // The page hosting B has yet to answer the job that hands the navigable over to it.
    spin_until("B being finalized"sv, [&] { return view->traversable().navigation_being_finalized(); });
    EXPECT(!view->traversable().is_being_handed_over());
    view->load_from_browser_ui(c);

    spin_until("both navigations ending"sv, [&] {
        return stopped && !view->traversable().ongoing_navigation_id().has_value() && !view->traversable().navigation_being_finalized();
    });
    view->on_console_message = nullptr;

    EXPECT_EQ(view->traversable().active_document().creation_url(), b);
    EXPECT_EQ(requests_for_c, 0u);
}

TEST_CASE(a_browser_navigation_reports_its_final_url_before_committing)
{
    TestFixture fixture { "TestBrowserSearch"sv };
    Test::PageServer server { [](StringView path) {
        if (path == "/redirect"sv)
            return Test::PageResponse { .status = "302 Found"sv, .headers = "Location: /results\r\n"sv };
        return Test::PageResponse { .body = "<title>Results</title>"sv };
    } };
    auto results = server.url("127.0.0.1"sv, "/results"sv);
    auto redirect = server.url("127.0.0.1"sv, "/redirect"sv);
    for (auto const& initial_url : { results, redirect }) {
        IGNORE_USE_IN_ESCAPING_LAMBDA Optional<Utf16String> loading;
        IGNORE_USE_IN_ESCAPING_LAMBDA Vector<URL::URL> displayed_urls;
        IGNORE_USE_IN_ESCAPING_LAMBDA bool committed = false;
        IGNORE_USE_IN_ESCAPING_LAMBDA bool finished = false;
        auto view = fixture.create_view();
        view->on_load_start = [&] { loading = view->traversable().tracked_load_navigation_id(); };
        view->on_url_change = [&](auto const& url) {
            EXPECT(!committed);
            displayed_urls.append(url);
        };
        view->on_top_level_navigation_commit = [&] {
            EXPECT(loading.has_value());
            EXPECT_EQ(view->traversable().active_document_load().navigation_id, loading);
            committed = true;
        };
        view->on_load_finish = [&](auto const&) { finished = true; };
        view->load_from_browser_ui(initial_url);
        spin_until("the browser navigation finishing"sv, [&] { return finished; });
        EXPECT(committed);
        if (initial_url == redirect)
            EXPECT_EQ(displayed_urls, (Vector { redirect, results }));
        else
            EXPECT_EQ(displayed_urls, (Vector { results }));
    }
}

TEST_CASE(a_single_word_host_offer_needs_both_the_lookup_and_the_matching_commit)
{
    auto host = URL::Parser::basic_parse("http://db/"sv).value();
    WebView::SingleWordHostLookup lookup;
    auto first = lookup.start();
    EXPECT(!lookup.did_resolve(first, host).has_value());
    EXPECT(!lookup.did_commit(false).has_value());
    EXPECT_EQ(lookup.did_commit(true), host);
    EXPECT(!lookup.did_commit(true).has_value());

    auto second = lookup.start();
    EXPECT(!lookup.did_commit(true).has_value());
    EXPECT(!lookup.did_resolve(first, host).has_value());
    EXPECT_EQ(lookup.did_resolve(second, host), host);

    auto third = lookup.start();
    EXPECT(!lookup.did_resolve(third, host).has_value());
    lookup.cancel();
    EXPECT(!lookup.did_commit(true).has_value());
    EXPECT(!lookup.did_resolve(third, host).has_value());
    lookup.start();
    EXPECT(!lookup.did_commit(true).has_value());
}

TEST_CASE(a_stop_ends_a_synchronous_request)
{
    TestFixture fixture { "TestStopDuringSynchronousRequest"sv };
    struct Case {
        bool stop_during_body { false };
        bool connect_devtools { false };
    };
    for (auto const& test_case : { Case {}, Case { .connect_devtools = true }, Case { .stop_during_body = true, .connect_devtools = true } }) {
        IGNORE_USE_IN_ESCAPING_LAMBDA bool waiting = false;
        Test::PageServer server { [&](StringView path) {
            if (path == "/wait"sv) {
                waiting = true;
                if (test_case.stop_during_body)
                    return Test::PageResponse { .body = "partial"sv, .missing_body_bytes = 100 };
                return Test::PageResponse { .hold = true };
            }
            if (path == "/again"sv)
                return Test::PageResponse { .body = "whole"sv };
            return Test::PageResponse { .body = R"(<!DOCTYPE html>
                <script>
                    const request = new XMLHttpRequest();
                    request.open("GET", "/wait", false);
                    try {
                        request.send();
                        document.title = "sent";
                    } catch (error) {
                        const result = `${error.name} ${request.readyState} ${request.status}`;
                        request.open("GET", "/again", false);
                        request.send();
                        document.title = `${result} ${request.responseText}`;
                    }
                </script>)"sv };
        } };
        auto view = fixture.create_view();
        // A page reports the bodies it receives only to DevTools.
        IGNORE_USE_IN_ESCAPING_LAMBDA bool received_part_of_body = false;
        view->on_network_response_body_received = [&](auto, auto const& data) {
            if (StringView { data.bytes() } == "partial"sv)
                received_part_of_body = true;
        };
        if (test_case.connect_devtools)
            view->did_connect_devtools_client();
        auto url = server.url("127.0.0.1"sv, "/page"sv);
        view->load_from_browser_ui(url);
        spin_until("the synchronous request"sv, [&] { return waiting && view->traversable().active_document().creation_url() == url; });
        if (test_case.stop_during_body)
            spin_until("the start of the body"sv, [&] { return received_part_of_body; });
        view->stop_loading();
        spin_until("the end of the request"sv, [&] { return view->title() == "NetworkError 4 0 whole"_utf16; });
        spin_until("the request's cancellation"sv, [&] { return server.held_requests_were_cancelled(); });
    }
}
