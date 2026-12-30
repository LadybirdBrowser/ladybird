/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/LexicalPath.h>
#include <LibCore/Directory.h>
#include <LibCore/File.h>
#include <LibCore/Promise.h>
#include <LibCore/System.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibWebCommon/HTML/VisibilityState.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/Extension.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <signal.h>

namespace {

class DiscardTestView final : public WebView::HeadlessWebView {
public:
    DiscardTestView()
        : HeadlessWebView(MUST(Gfx::load_system_theme(LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv).string())), { 800, 600 })
    {
        MUST(initialize_tab(Web::HTML::VisibilityState::Visible));
    }

    void advance_discard_timer_to(AK::Duration elapsed)
    {
        auto timer = m_discard_timer;
        EXPECT(timer && timer->is_active());
        if (!timer || !timer->is_active())
            return;
        timer->stop();
        if (elapsed >= timer->interval())
            timer->on_timeout();
    }
};

NonnullOwnPtr<DiscardTestView> background_tab(Test::PageServer& server)
{
    auto view = make<DiscardTestView>();
    auto url = server.url("127.0.0.1"sv, "/page"sv);
    bool loaded = false;
    view->on_load_finish = [&](auto const& finished_url) { loaded = finished_url == url; };
    view->load_from_browser_ui(url);
    VERIFY(Test::spin_until([&] { return loaded; }));
    view->on_load_finish = nullptr;
    view->set_current_tab_of_window(false);
    view->set_system_visibility_state(Web::HTML::VisibilityState::Hidden);
    return view;
}

NonnullRefPtr<Core::Promise<Empty>> pause_history_queue(WebView::ViewImplementation& view)
{
    RefPtr<Core::Promise<Empty>> resume;
    view.traversable().append_history_queue_steps([&](auto done) { resume = move(done); });
    VERIFY(Test::spin_until([&] { return !!resume; }));
    return resume.release_nonnull();
}

}

TEST_CASE(extension_discard_waits_for_history_after_the_page_has_saved)
{
    Test::HeadlessTestEnvironment environment { "TestExtensionDiscard"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { [](StringView) { return Test::PageResponse {}; } };
    auto view = background_tab(server);

    bool finished = false;
    view->discard_for_extension([&] { finished = true; });
    VERIFY(view->discard_requested());
    // This step runs after the request for the top-level snapshot, but ahead of the step queued by its reply.
    auto resume = pause_history_queue(*view);
    bool replied = false;
    view->page().async_check_responsiveness([&](IPC::ReplyOr<void> reply) { replied = !reply.is_error(); });
    VERIFY(Test::spin_until([&] { return replied; }));
    view->advance_discard_timer_to(AK::Duration::from_seconds(29));
    EXPECT(!finished);
    resume->resolve({});
    VERIFY(Test::spin_until([&] { return finished; }));
    EXPECT(view->is_discarded());
}

TEST_CASE(extension_discard_leaves_an_unresponsive_page_loaded)
{
    Test::HeadlessTestEnvironment environment { "TestUnresponsiveExtensionDiscard"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { [](StringView) { return Test::PageResponse {}; } };
    auto view = background_tab(server);
    auto pid = view->page().client().pid();
    VERIFY(pid > 0);
    MUST(Core::System::kill(pid, SIGSTOP));

    bool finished = false;
    view->discard_for_extension([&] { finished = true; });
    bool sent = false;
    view->traversable().append_history_queue_steps([&](auto done) {
        sent = true;
        done->resolve({});
    });
    VERIFY(Test::spin_until([&] { return sent; }));
    EXPECT(!finished);
    view->advance_discard_timer_to(AK::Duration::from_seconds(30));
    MUST(Core::System::kill(pid, SIGCONT));
    EXPECT(finished);
    EXPECT(!view->is_discarded());
    VERIFY(Test::spin_until([&] { return view->page().history_requests().is_empty() && !view->traversable().has_pending_history_steps(); }));
    EXPECT(!view->is_discarded());
}

TEST_CASE(extension_discard_expires_during_synchronous_xhr_after_push_state)
{
    Test::HeadlessTestEnvironment environment { "TestExtensionDiscardXHR"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { [](StringView path) { return Test::PageResponse { .hold = path == "/held"sv }; } };
    auto view = background_tab(server);
    view->run_javascript(R"(
        history.pushState({}, "", "#pushed");
        const request = new XMLHttpRequest();
        request.open("GET", "/held", false);
        request.send();
    )"_string);
    VERIFY(Test::spin_until([&] { return server.holds_a_response() && view->traversable().has_pending_history_steps(); }));

    int completions = 0;
    view->discard_for_extension([&] { ++completions; });
    bool replied = false;
    view->page().async_check_responsiveness([&](IPC::ReplyOr<void> reply) { replied = !reply.is_error(); });
    VERIFY(Test::spin_until([&] { return replied; }));
    EXPECT_EQ(completions, 0);
    view->advance_discard_timer_to(AK::Duration::from_seconds(30));
    EXPECT_EQ(completions, 1);
    EXPECT(!view->discard_requested());
    EXPECT(!view->is_discarded());
    server.send_held_responses();
    VERIFY(Test::spin_until([&] { return !view->traversable().has_pending_history_steps(); }));
    EXPECT(!view->is_discarded());

    view->discard_for_extension([&] { ++completions; });
    EXPECT(Test::spin_until([&] { return completions == 2; }));
    EXPECT(view->is_discarded());
}

TEST_CASE(extension_discard_answers_for_both_tabs_and_ignores_late_approval)
{
    Test::HeadlessTestEnvironment environment { "TestExtensionDiscardBatch"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto directory = ByteString::formatted("{}/extension", environment.directory());
    TRY_OR_FAIL(Core::Directory::create(directory, Core::Directory::CreateDirectories::Yes));
    auto write_file = [&](StringView name, StringView contents) -> ErrorOr<void> {
        auto file = TRY(Core::File::open(ByteString::formatted("{}/{}", directory, name), Core::File::OpenMode::Write));
        return file->write_until_depleted(contents.bytes());
    };
    TRY_OR_FAIL(write_file("manifest.json"sv, R"({ "manifest_version": 2, "name": "Test", "version": "1.0" })"sv));
    TRY_OR_FAIL(write_file("page.html"sv, "<title>ready</title>"sv));
    auto extension = TRY_OR_FAIL(app->load_extension(directory));
    auto caller = Test::create_view();
    Utf16String title;
    caller->on_title_change = [&](auto const& value) { title = value; };
    caller->load_from_browser_ui(extension->base_url().complete_url("page.html"sv).release_value());
    VERIFY(Test::spin_until([&] { return title == "ready"sv; }));

    Test::PageServer server { [](StringView) { return Test::PageResponse {}; } };
    auto stuck = background_tab(server);
    auto other = background_tab(server);
    constexpr auto script = R"js(
        (async () => {
            const report = { tabs: ["this", ...ids], current: 0, handleDiscards: true };
            JSON.parse(await internals.reportWindowForTesting(JSON.stringify(report)));
            const done = browser.tabs.discard(ids);
            const requests = new Map();
            while (requests.size < ids.length) {
                const request = JSON.parse(await internals.windowRequestForTesting());
                if (request.kind !== "discard") throw new Error(request.kind);
                requests.set(request.tab, request.id);
            }
            async function approve(tab) {
                const error = await internals.answerWindowRequestForTesting(JSON.stringify({ id: requests.get(tab) }));
                if (error) throw new Error(error);
            }
            await approve(ids[1]);
            await done;
            await approve(ids[0]);
            document.title = "done";
        })().catch(error => document.title = error.message);
    )js"sv;
    caller->run_javascript(MUST(String::formatted("const ids = [{}, {}];{}", stuck->view_id(), other->view_id(), script)));
    VERIFY(Test::spin_until([&] { return other->is_discarded() || title != "ready"sv; }));
    EXPECT_EQ(title, "ready"sv);
    EXPECT(other->is_discarded());
    EXPECT(stuck->discard_requested());
    stuck->advance_discard_timer_to(AK::Duration::from_seconds(30));
    VERIFY(Test::spin_until([&] { return title != "ready"sv; }));
    EXPECT_EQ(title, "done"sv);
    EXPECT(!stuck->discard_requested());
    VERIFY(Test::spin_until([&] { return !stuck->traversable().has_pending_history_steps(); }));
    EXPECT(!stuck->is_discarded());
    caller->on_title_change = nullptr;
}

enum class ReloadStarts {
    BeforeDiscard,
    DuringDiscard,
    BeforeAnotherNavigation,
};

static void test_discard_during_child_reload(ReloadStarts when)
{
    Test::HeadlessTestEnvironment environment { "TestExtensionDiscardChildReload"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    bool hold = false;
    bool navigating = false;
    bool reloading = false;
    Test::PageServer server { [&](StringView path) {
        if (path == "/page"sv)
            return Test::PageResponse { .body = "<iframe src='/child'></iframe>"sv };
        if (path == "/next"sv) {
            navigating = true;
            return Test::PageResponse { .status = "204 No Content"sv, .hold = true };
        }
        if (hold && path == "/child"sv) {
            reloading = true;
            return Test::PageResponse { .hold = true };
        }
        return Test::PageResponse {};
    } };
    auto view = background_tab(server);
    hold = true;
    bool finished = false;
    auto discard = [&] { view->discard_for_extension([&] { finished = true; }); };

    if (when == ReloadStarts::BeforeDiscard) {
        view->run_javascript("frames[0].location.reload()"_string);
        VERIFY(Test::spin_until([&] { return reloading; }));
        discard();
    } else if (when == ReloadStarts::DuringDiscard) {
        auto resume = pause_history_queue(*view);
        bool queued = false;
        view->on_title_change = [&](auto const& title) { queued = title == "queued"sv; };
        view->run_javascript("frames[0].location.reload(); document.title = 'queued'"_string);
        VERIFY(Test::spin_until([&] { return queued; }));
        view->on_title_change = nullptr;
        discard();
        EXPECT(view->discard_requested());
        resume->resolve({});
        VERIFY(Test::spin_until([&] { return reloading; }));
    } else {
        auto resume = pause_history_queue(*view);
        view->run_javascript("frames[0].location.reload(); frames[0].location.href = '/next'"_string);
        VERIFY(Test::spin_until([&] { return navigating; }));
        resume->resolve({});
        VERIFY(Test::spin_until([&] { return reloading; }));
        server.send_held_responses("/next"sv);
        auto& child = *view->traversable().children().first();
        VERIFY(Test::spin_until([&] { return !child.has_uncommitted_navigation(); }));
        discard();
        EXPECT(!finished);
        view->advance_discard_timer_to(AK::Duration::from_seconds(30));
        EXPECT(finished);
    }
    EXPECT(server.holds_a_response());
    EXPECT(Test::spin_until([&] { return finished; }));
    EXPECT(!view->is_discarded());
    server.send_held_responses();
    VERIFY(Test::spin_until([&] { return !view->traversable().has_pending_history_steps(); }));
    EXPECT(!view->is_discarded());

    finished = false;
    discard();
    VERIFY(Test::spin_until([&] { return finished; }));
    EXPECT(view->is_discarded());
}

TEST_CASE(extension_discard_does_not_wait_for_a_child_reload)
{
    test_discard_during_child_reload(ReloadStarts::BeforeDiscard);
}

TEST_CASE(extension_discard_stops_waiting_when_a_child_reload_starts)
{
    test_discard_during_child_reload(ReloadStarts::DuringDiscard);
}

TEST_CASE(extension_discard_during_a_reload_overlapped_by_another_navigation)
{
    test_discard_during_child_reload(ReloadStarts::BeforeAnotherNavigation);
}

TEST_CASE(extension_discard_stops_waiting_when_a_dialog_opens)
{
    Test::HeadlessTestEnvironment environment { "TestExtensionDiscardDialog"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { [](StringView) { return Test::PageResponse {}; } };
    auto view = background_tab(server);
    auto resume = pause_history_queue(*view);

    bool finished = false;
    view->discard_for_extension([&] { finished = true; });
    EXPECT(view->discard_requested());
    view->run_javascript("alert('waiting')"_string);
    VERIFY(Test::spin_until([&] { return view->traversable().has_open_dialog(); }));
    EXPECT(finished);
    EXPECT(!view->is_discarded());
    view->alert_closed();
    resume->resolve({});
    VERIFY(Test::spin_until([&] { return finished && !view->traversable().has_pending_history_steps(); }));
    EXPECT(!view->is_discarded());
}
