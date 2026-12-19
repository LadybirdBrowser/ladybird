/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/LexicalPath.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Promise.h>
#include <LibCore/System.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWeb/UIEvents/InputEvent.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/ExtensionSidebar.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/ProcessResponsiveness.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <signal.h>
#include <stdlib.h>

namespace {

void click(WebView::ViewImplementation& view)
{
    view.enqueue_input_event(Web::MouseEvent {
        .type = Web::MouseEvent::Type::MouseDown,
        .position = { 10, 10 },
        .screen_position = { 10, 10 },
        .button = Web::UIEvents::MouseButton::Primary,
        .buttons = Web::UIEvents::MouseButton::Primary,
        .click_count = 1,
        .browser_data = nullptr,
    });
    view.enqueue_input_event(Web::MouseEvent {
        .type = Web::MouseEvent::Type::MouseUp,
        .position = { 10, 10 },
        .screen_position = { 10, 10 },
        .button = Web::UIEvents::MouseButton::Primary,
        .buttons = Web::UIEvents::MouseButton::None,
        .click_count = 1,
        .browser_data = nullptr,
    });
}

}

TEST_CASE(before_unload)
{
    Test::HeadlessTestEnvironment environment { "TestBeforeUnload"sv };

    auto app = TRY_OR_FAIL(environment.create_application());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });

    size_t loads_finished = 0;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };
    Core::EventLoop::current().spin_until([&] { return loads_finished == 1; });

    auto source_url = URL::Parser::basic_parse("data:text/html,<title>source</title><button style='width:100px;height:100px' onclick=\"document.title='activated'\">Activate</button><script>onbeforeunload=e=>e.preventDefault()</script>"sv).release_value();
    auto destination_url = URL::Parser::basic_parse("data:text/html,<title>destination</title>Destination"sv).release_value();

    auto view_is_at = [&](URL::URL const& url) { return view->url().serialize() == url.serialize(); };
    auto load_and_wait = [&](URL::URL const& url) {
        auto expected_loads_finished = loads_finished + 1;
        view->load_from_browser_ui(url);
        Core::EventLoop::current().spin_until([&] { return loads_finished >= expected_loads_finished && view_is_at(url); });
    };
    auto activate_page = [&] {
        bool activated = false;
        view->on_title_change = [&](auto const& title) { activated = title == "activated"sv; };
        click(*view);
        Core::EventLoop::current().spin_until([&] { return activated; });
        view->on_title_change = {};
    };

    // Frontends without a beforeunload handler must act as if the user chose Leave.
    load_and_wait(source_url);
    activate_page();
    load_and_wait(destination_url);

    size_t prompt_count = 0;
    bool accept_prompt = false;
    bool adopt_navigation_prompt_for_close = false;
    Optional<bool> adopted_close_preflight_result;
    Optional<String> prompt_source;
    view->on_request_before_unload = [&](auto const& source, auto on_complete) {
        ++prompt_count;
        prompt_source = source;
        if (adopt_navigation_prompt_for_close) {
            view->request_close_preflight([&](bool approved) {
                adopted_close_preflight_result = approved;
            });
        }
        on_complete(accept_prompt);
    };

    // A cancellation request without sticky activation must not show a prompt.
    load_and_wait(source_url);
    load_and_wait(destination_url);
    VERIFY(prompt_count == 0);

    // Stay cancels the navigation. The opaque data: origin uses the scheme fallback.
    load_and_wait(source_url);
    activate_page();
    auto loads_finished_before_cancellation = loads_finished;
    view->load_from_browser_ui(destination_url);
    Core::EventLoop::current().spin_until([&] { return loads_finished > loads_finished_before_cancellation; });
    VERIFY(prompt_count == 1);
    VERIFY(prompt_source == "data://"sv);
    VERIFY(view_is_at(source_url));

    // A subsequent navigation may ask once again, and Leave allows it to proceed.
    accept_prompt = true;
    load_and_wait(destination_url);
    VERIFY(prompt_count == 2);

    auto request_close_preflight = [&] {
        Optional<bool> result;
        view->request_close_preflight([&](bool approved) {
            result = approved;
        });
        Core::EventLoop::current().spin_until([&] { return result.has_value(); });
        return *result;
    };

    // A close preflight asks without closing the page.
    load_and_wait(source_url);
    activate_page();
    accept_prompt = false;
    VERIFY(!request_close_preflight());
    VERIFY(view_is_at(source_url));
    VERIFY(prompt_count == 3);

    accept_prompt = true;
    VERIFY(request_close_preflight());
    VERIFY(view_is_at(source_url));
    VERIFY(prompt_count == 4);

    // A close preflight adopts an already-open navigation prompt instead of showing another one.
    adopt_navigation_prompt_for_close = true;
    accept_prompt = false;
    auto prompt_count_before_adoption = prompt_count;
    view->load_from_browser_ui(destination_url);
    Core::EventLoop::current().spin_until([&] { return adopted_close_preflight_result.has_value(); });
    VERIFY(!*adopted_close_preflight_result);
    VERIFY(view_is_at(source_url));
    VERIFY(prompt_count == prompt_count_before_adoption + 1);

    adopted_close_preflight_result.clear();
    accept_prompt = true;
    prompt_count_before_adoption = prompt_count;
    view->load_from_browser_ui(destination_url);
    Core::EventLoop::current().spin_until([&] { return adopted_close_preflight_result.has_value(); });
    VERIFY(*adopted_close_preflight_result);
    VERIFY(view_is_at(source_url));
    VERIFY(prompt_count == prompt_count_before_adoption + 1);

    // Forward can supersede Back with the prompt still open, or after Leave but before the page replies.
    // In both cases the close must get the answer exactly once.
    for (bool accept : { false, true }) {
        Function<void(bool)> answer;
        view->on_request_before_unload = [&](auto const&, auto respond) {
            VERIFY(!answer);
            answer = move(respond);
        };
        bool back_finished = false;
        view->traverse_the_history_by_delta(-1, WebView::CheckForCancelation::Yes, [&] { back_finished = true; });
        Core::EventLoop::current().spin_until([&] { return !!answer; });

        Optional<bool> approved;
        view->request_close_preflight([&](bool result) {
            VERIFY(!approved.has_value());
            approved = result;
        });
        if (accept)
            answer(true);
        view->traverse_the_history_by_delta(1);
        VERIFY(back_finished);
        VERIFY(!approved.has_value());
        if (!accept)
            answer(false);

        Core::EventLoop::current().spin_until([&] { return !view->traversable().is_checking_if_unloading_is_canceled(); });
        VERIFY(approved == accept);
        VERIFY(view_is_at(source_url));
    }

    // Supersede Back after dispatching its check but before the prompt reaches the Hub.
    bool checked = false;
    view->on_title_change = [&](auto const& title) { checked = title == "checked"sv; };
    view->run_javascript("addEventListener('beforeunload', () => setTimeout(() => document.title = 'checked'), { once: true })"_string);
    view->on_request_before_unload = [](auto const&, auto) { VERIFY_NOT_REACHED(); };
    RefPtr<Core::Promise<Empty>> resume_history;
    view->traversable().append_history_queue_steps([&](auto done) { resume_history = move(done); });
    Core::EventLoop::current().spin_until([&] { return !!resume_history; });
    view->traverse_the_history_by_delta(-1);
    resume_history->resolve({});
    VERIFY(view->traversable().is_checking_if_unloading_is_canceled());
    view->traverse_the_history_by_delta(1);
    Core::EventLoop::current().spin_until([&] { return checked; });
    VERIFY(view_is_at(source_url));
    view->on_title_change = {};
    view->on_request_before_unload = {};

    bool closed = false;
    view->on_close = [&] { closed = true; };
    auto close_without_prompting = view->prepare_for_close_without_prompting();
    close_without_prompting();
    Core::EventLoop::current().spin_until([&] { return closed; });

    outln("PASS: beforeunload prompt handling");
}

TEST_CASE(before_unload_in_remote_frame)
{
    Test::HeadlessTestEnvironment environment { "TestBeforeUnloadInRemoteFrame"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    String parent_page;
    Test::PageServer server { [&](StringView path) {
        if (path == "/parent"sv)
            return Test::PageResponse { .body = parent_page };
        return Test::PageResponse { .body = R"html(<!DOCTYPE html>
            <script>
                let count = 0;
                onclick = () => parent.postMessage("activated", "*");
                onbeforeunload = event => {
                    ++count;
                    event.preventDefault();
                };
                onmessage = event => {
                    if (event.data === "reload") {
                        onbeforeunload = null;
                        location.reload();
                        return;
                    }
                    parent.postMessage(count, "*");
                };
            </script>)html"sv };
    } };
    parent_page = MUST(String::formatted(R"html(<!DOCTYPE html>
        <iframe style="position:fixed;inset:0;border:0" src="{}"></iframe>
        <script>
            let count = 0;
            onmessage = event => document.title = event.data === "activated" ? "activated" : count + "/" + event.data;
            onbeforeunload = event => {{
                ++count;
                event.preventDefault();
            }};
        </script>)html",
        server.url("localhost"sv, "/child"sv)));

    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });
    auto parent_url = server.url("127.0.0.1"sv, "/parent"sv);
    bool finished = false;
    view->on_load_finish = [&](auto const&) { finished = true; };
    Core::EventLoop::current().spin_until([&] { return finished; });
    finished = false;
    view->load_from_browser_ui(parent_url);
    Core::EventLoop::current().spin_until([&] { return finished; });
    VERIFY(view->traversable().children().size() == 1);
    VERIFY(!view->page().hosts_active_document_of(*view->traversable().children().first()));

    Utf16String title;
    view->on_title_change = [&](auto const& new_title) { title = new_title; };
    click(*view);
    Core::EventLoop::current().spin_until([&] { return title == "activated"sv; });

    // The remote child refuses first. The parent must still fire beforeunload without a second prompt.
    size_t prompts = 0;
    view->on_request_before_unload = [&](auto const&, auto respond) {
        ++prompts;
        respond(false);
    };
    finished = false;
    view->load_from_browser_ui(server.url("127.0.0.1"sv, "/next"sv));
    Core::EventLoop::current().spin_until([&] { return finished; });
    VERIFY(view->url() == parent_url);
    VERIFY(prompts == 1);
    auto check_counts = [&](StringView expected) {
        title = {};
        view->run_javascript("frames[0].postMessage('counts', '*')"_string);
        Core::EventLoop::current().spin_until([&] { return !title.is_empty(); });
        VERIFY(title == expected);
    };
    check_counts("1/1"sv);

    // Adopt the child's prompt. Leave approves the close, but must not resume the navigation.
    Optional<bool> approved;
    view->on_request_before_unload = [&](auto const&, auto respond) {
        ++prompts;
        view->request_close_preflight([&](bool result) { approved = result; });
        respond(true);
    };
    finished = false;
    view->load_from_browser_ui(server.url("127.0.0.1"sv, "/next"sv));
    Core::EventLoop::current().spin_until([&] { return finished && approved.has_value(); });
    VERIFY(*approved);
    VERIFY(prompts == 2);
    VERIFY(view->url() == parent_url);
    check_counts("2/2"sv);

    // Replace the child's document as the original check finishes. The close must fire beforeunload
    // in the new document even though the frame itself was already asked.
    approved.clear();
    auto& child = *view->traversable().children().first();
    auto child_id = child.id();
    view->traversable().check_if_unloading_is_canceled(child, [&](auto result) {
        VERIFY(result == Web::HTML::CheckIfUnloadingIsCanceledResult::CanceledByNavigate);
        view->run_javascript(R"(
            document.querySelector("iframe").onload = () => document.title = "reloaded";
            frames[0].postMessage("reload", "*");
        )"_string);
        Core::EventLoop::current().spin_until([&] { return title == "reloaded"sv; });
    });
    Core::EventLoop::current().spin_until([&] { return approved.has_value(); });
    VERIFY(*approved);
    VERIFY(prompts == 3);
    VERIFY(child_id == view->traversable().children().first()->id());
    check_counts("3/1"sv);

    click(*view);
    Core::EventLoop::current().spin_until([&] { return title == "activated"sv; });

    // Window close and quit must consult a remote child even when it has the only handler.
    view->run_javascript("onbeforeunload = null; document.title = 'ready'"_string);
    Core::EventLoop::current().spin_until([&] { return title == "ready"sv; });
    for (bool accept : { false, true }) {
        approved.clear();
        view->on_request_before_unload = [&, accept](auto const&, auto respond) {
            ++prompts;
            respond(accept);
        };
        view->request_close_preflight([&](bool result) { approved = result; });
        Core::EventLoop::current().spin_until([&] { return approved.has_value(); });
        VERIFY(*approved == accept);
    }
    VERIFY(prompts == 5);
    check_counts("3/3"sv);

    // Crash recovery can abandon an approved close before its steps run. A subsequent close must prompt again.
    view->traversable().definitely_close_top_level_traversable(false);
    view->traversable().abandon_history_operations();

    // Canceling the tab close in the child must clear window.closed and allow another attempt.
    bool closed = false;
    view->on_close = [&] { closed = true; };
    size_t close_prompts = 0;
    view->on_request_before_unload = [&](auto const&, auto respond) { respond(++close_prompts == 2); };
    view->request_close();
    Core::EventLoop::current().spin_until([&] { return close_prompts == 1 && !view->traversable().hosted_state()->is_closing; });
    VERIFY(!closed);
    check_counts("3/4"sv);

    view->request_close();
    Core::EventLoop::current().spin_until([&] { return closed; });
    VERIFY(close_prompts == 2);
}

TEST_CASE(tab_close_waits_only_once_for_unresponsive_nested_frames)
{
    Test::HeadlessTestEnvironment environment { "TestUnresponsiveFrameOnClose"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    String parent_page;
    Test::PageServer server { [&](StringView path) {
        return Test::PageResponse { .body = path == "/parent"sv ? parent_page.bytes_as_string_view() : "<!DOCTYPE html><iframe srcdoc='nested'></iframe>"sv };
    } };
    parent_page = MUST(String::formatted(R"(<iframe src="{}"></iframe>)", server.url("localhost"sv, "/child"sv)));

    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });
    size_t loads_finished = 0;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };
    Core::EventLoop::current().spin_until([&] { return loads_finished == 1; });
    view->load_from_browser_ui(server.url("127.0.0.1"sv, "/parent"sv));
    Core::EventLoop::current().spin_until([&] { return loads_finished == 2; });

    auto& traversable = view->traversable();
    VERIFY(traversable.children().size() == 1);
    auto& child = *traversable.children().first();
    auto child_page = traversable.page_hosting(child);
    VERIFY(child_page && &child_page->client() != &view->page().client());
    VERIFY(child.children().size() == 1);
    auto grandchild_page = traversable.page_hosting(*child.children().first());
    VERIFY(grandchild_page && &grandchild_page->client() == &child_page->client());
    bool closed = false;
    view->on_close = [&] { closed = true; };
    auto pid = child_page->client().pid();
    VERIFY(pid > 0);

    // The history steps of the loads can still need a reply from the child, and the close waits for them.
    bool history_steps_finished = false;
    traversable.append_history_queue_steps([&](auto promise) {
        history_steps_finished = true;
        promise->resolve({});
    });
    Core::EventLoop::current().spin_until([&] { return history_steps_finished; });
    MUST(Core::System::kill(pid, SIGSTOP));

    // Start an approved close and wait until it needs the innermost frame's unload reply.
    traversable.definitely_close_top_level_traversable(false);
    Core::EventLoop::current().spin_until([&] { return traversable.active_document().unload_counter() > 0; });
    bool advanced = false;
    traversable.append_history_queue_steps([&](auto promise) {
        advanced = true;
        promise->resolve({});
    });

    // Send a check, then time it out. Both frames must finish with this one missed check.
    WebView::ResponsivenessWatch::check();
    WebView::ResponsivenessWatch::check();
    Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
    MUST(Core::System::kill(pid, SIGCONT));
    VERIFY(advanced);
    Core::EventLoop::current().spin_until([&] { return closed; });
}

TEST_CASE(tab_close_does_not_wait_for_history_steps_of_an_unresponsive_frame)
{
    Test::HeadlessTestEnvironment environment { "TestUnresponsiveHistoryStepOnClose"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    String parent_page;
    Test::PageServer server { [&](StringView path) {
        return Test::PageResponse { .body = path == "/parent"sv ? parent_page.bytes_as_string_view() : "<!DOCTYPE html>"sv };
    } };
    parent_page = MUST(String::formatted(R"(<iframe src="{}"></iframe>)", server.url("localhost"sv, "/child"sv)));

    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });
    auto& loop = Core::EventLoop::current();
    size_t loads_finished = 0;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };
    loop.spin_until([&] { return loads_finished == 1; });
    view->load_from_browser_ui(server.url("127.0.0.1"sv, "/parent"sv));
    loop.spin_until([&] { return loads_finished == 2; });

    auto& traversable = view->traversable();
    VERIFY(traversable.children().size() == 1);
    auto child_page = traversable.page_hosting(*traversable.children().first());
    VERIFY(child_page && &child_page->client() != &view->page().client());
    auto pid = child_page->client().pid();
    VERIFY(pid > 0);
    MUST(Core::System::kill(pid, SIGSTOP));

    // Creating each of these frames queues a history step that needs a reply from the child.
    bool created = false;
    view->on_title_change = [&](auto const& title) { created = title == "created"sv; };
    view->run_javascript("for (let i = 0; i < 2; ++i) document.body.append(document.createElement('iframe')); document.title = 'created'"_string);
    loop.spin_until([&] { return created && child_page->owes_reply() && !view->page().owes_reply(); });

    // A page can leave the history job of a frame that it removes without a reply.
    view->page().owe_reply({ WebView::OwedReply::Kind::ChangingJob, app->allocate_ui_process_cross_process_id(), app->allocate_ui_process_cross_process_id() });

    bool closed = false;
    view->on_close = [&] { closed = true; };
    traversable.definitely_close_top_level_traversable(false);

    // Missing a single check must be enough for the close to get past both steps.
    WebView::ResponsivenessWatch::check();
    WebView::ResponsivenessWatch::check();
    loop.spin_until([&] { return closed; });
    MUST(Core::System::kill(pid, SIGCONT));
}

TEST_CASE(tab_close_does_not_wait_for_an_unresponsive_display_page)
{
    Test::HeadlessTestEnvironment environment { "TestUnresponsivePageOnClose"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    for (bool prompt_to_unload : { false, true }) {
        auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
        bool loaded = false;
        view->on_load_finish = [&](auto const&) { loaded = true; };
        auto& loop = Core::EventLoop::current();
        loop.spin_until([&] { return loaded; });

        bool closed = false;
        view->on_close = [&] {
            VERIFY(!closed);
            closed = true;
        };
        auto pid = view->page().client().pid();
        VERIFY(pid > 0);
        MUST(Core::System::kill(pid, SIGSTOP));

        // Miss a single check, either during beforeunload or during the final unload itself.
        auto miss_check = [] {
            WebView::ResponsivenessWatch::check();
            WebView::ResponsivenessWatch::check();
        };
        auto& traversable = view->traversable();
        traversable.definitely_close_top_level_traversable(prompt_to_unload);
        if (prompt_to_unload) {
            miss_check();
            loop.spin_until([&] { return !traversable.is_checking_if_unloading_is_canceled(); });
        }

        bool dispatched = false;
        traversable.append_history_queue_steps([&](auto promise) {
            dispatched = true;
            promise->resolve({});
        });
        loop.spin_until([&] { return dispatched; });
        if (!prompt_to_unload)
            miss_check();
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
        MUST(Core::System::kill(pid, SIGCONT));
        VERIFY(closed);
    }
}

TEST_CASE(sidebar_denies_fullscreen_and_retries_a_canceled_navigation)
{
    Test::HeadlessTestEnvironment environment { "TestSidebarNavigation"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(path.string()));
    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });
    class Sidebar final : public WebView::ExtensionSidebar {
    public:
        explicit Sidebar(WebView::ViewImplementation& view)
            : ExtensionSidebar("example"_string)
            , m_view(view)
        {
        }

        virtual WebView::ViewImplementation& view() override { return m_view; }

    private:
        WebView::ViewImplementation& m_view;
    } sidebar(*view);
    sidebar.attach();
    auto fullscreen_page = URL::Parser::basic_parse("data:text/html,<script>onclick=()=>document.documentElement.requestFullscreen().then(()=>document.title='entered',()=>document.title='denied')</script>"sv).release_value();

    bool finished = false;
    view->on_load_finish = [&](auto const&) { finished = true; };
    auto wait_for_load = [&] {
        Core::EventLoop::current().spin_until([&] { return finished; });
        finished = false;
    };
    wait_for_load();
    sidebar.show(fullscreen_page);
    wait_for_load();
    Optional<bool> denied;
    view->on_title_change = [&](auto const& title) {
        if (title == "entered"sv || title == "denied"sv)
            denied = title == "denied"sv;
    };
    click(*view);
    Core::EventLoop::current().spin_until([&] { return denied.has_value(); });
    EXPECT(*denied);
    EXPECT(view->is_fullscreen() == Web::ViewportIsFullscreen::No);

    auto source = URL::Parser::basic_parse("data:text/html,<script>onbeforeunload=e=>e.preventDefault();onclick=()=>document.title='activated'</script>"sv).release_value();
    auto destination = URL::Parser::basic_parse("data:text/html,Destination"sv).release_value();
    sidebar.show(source);
    wait_for_load();
    bool activated = false;
    view->on_title_change = [&](auto const& title) { activated = title == "activated"sv; };
    click(*view);
    Core::EventLoop::current().spin_until([&] { return activated; });

    size_t prompts = 0;
    view->on_request_before_unload = [&](auto const&, auto answer) { answer(++prompts == 2); };
    sidebar.show(destination);
    wait_for_load();
    EXPECT_EQ(prompts, 1u);
    EXPECT(view->url() == source);
    sidebar.show(destination);
    EXPECT(view->is_loading());
    if (!view->is_loading())
        return;
    wait_for_load();
    EXPECT_EQ(prompts, 2u);
    EXPECT(view->url() == destination);
    sidebar.show(destination);
    EXPECT(!view->is_loading());
}
