/*
 * Copyright (c) 2027-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/StringBuilder.h>
#include <LibCore/File.h>
#include <LibCore/System.h>
#include <LibTest/TestCase.h>
#include <LibWebCommon/HTML/VisibilityState.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <signal.h>

namespace {

using State = Web::ScreenWakeLockState;

constexpr auto player = R"html(
    <!doctype html>
    <video id="video" src="/video" muted loop></video>
    <script>
        const video = document.getElementById("video");
        onmessage = async ({ data }) => {
            if (data.action == "play") {
                // Keep the clip from looping through a seek while another process handles a command.
                video.playbackRate = 0;
                await video.play();
            } else if (data.action == "pause") {
                video.pause();
            } else if (data.action == "finish") {
                video.loop = false;
                const ended = new Promise(resolve => video.onended = resolve);
                video.playbackRate = 1;
                await ended;
            } else {
                document.title = data;
                return;
            }
            top.postMessage(data.reply, "*");
        };
    </script>
)html"sv;

void wait_for_page_messages(WebView::WebContentPage& page)
{
    bool replied = false;
    page.async_check_responsiveness([&](IPC::ReplyOr<void> result) { replied = !result.is_error(); });
    VERIFY(Test::spin_until([&] { return replied; }));
}

struct Playback {
    explicit Playback(std::initializer_list<StringView> sites)
        : app(MUST(environment.create_application(Array { "--allow-popups"sv })))
    {
        auto file = MUST(Core::File::open("../LibWeb/Assets/opus-and-red-64x36-video-in-track-2.webm"sv, Core::File::OpenMode::Read));
        video = MUST(file->read_until_eof());

        StringBuilder builder;
        builder.append(player);
        for (auto site : sites)
            builder.appendff(R"(<iframe src="{}" allow="autoplay"></iframe>)", server.url(site, "/frame"sv));
        page = builder.to_byte_string();

        view->on_screen_wake_lock_state_changed = [&](State state) { changes.append(state); };
        view->on_title_change = [&](auto const& value) { title = value; };
        view->on_load_finish = [&](auto const&) { ++loads; };
        VERIFY(Test::spin_until([&] { return loads == 1; }));
        view->load_from_browser_ui(server.url("127.0.0.1"sv, "/"sv));
        VERIFY(Test::spin_until([&] { return loads == 2; }));
        VERIFY(view->traversable().children().size() == sites.size());
    }

    WebView::WebContentPage& frame(size_t index = 0)
    {
        return *view->traversable().children()[index]->active_document().host();
    }

    void command(StringView action, Optional<size_t> frame_index = {})
    {
        auto target = frame_index.has_value() ? ByteString::formatted("frames[{}]", *frame_index) : ByteString { "window" };
        auto reply = ByteString::formatted("done {}", ++commands);
        view->run_javascript(MUST(String::formatted("{}.postMessage({{ action: '{}', reply: '{}' }}, '*')", target, action, reply)));
        VERIFY(Test::spin_until([&] { return title == reply.view(); }));

        // The title comes from the top-level page. Wait for the player's own IPC messages before checking for no change.
        wait_for_page_messages(frame_index.has_value() ? frame(*frame_index) : view->page());
    }

    void play_frame()
    {
        VERIFY(&frame() != &view->page());
        command("play"sv, 0);
        expect_held();
    }

    void expect_held() const
    {
        EXPECT(Test::spin_until([&] { return !changes.is_empty(); }));
        EXPECT_EQ(changes.size(), 1u);
        if (!changes.is_empty())
            EXPECT(changes.first() == State::Acquired);
    }

    void expect_released() const
    {
        EXPECT(Test::spin_until([&] { return changes.size() >= 2; }));
        EXPECT_EQ(changes.size(), 2u);
        if (!changes.is_empty())
            EXPECT(changes.last() == State::Released);
    }

    Test::HeadlessTestEnvironment environment { "TestScreenWakeLock"sv };
    NonnullOwnPtr<Test::HeadlessApplication> app;
    ByteBuffer video;
    ByteString page;
    Test::PageServer server { [&](StringView path) -> Test::PageResponse {
        if (path == "/video"sv)
            return { .content_type = "video/webm"sv, .body = StringView { video.bytes() } };
        if (path == "/frame"sv)
            return { .body = player };
        if (path == "/"sv)
            return { .body = page };
        return { .body = "<!doctype html>other"sv };
    } };
    Vector<State> changes;
    Utf16String title;
    size_t loads { 0 };
    size_t commands { 0 };
    NonnullOwnPtr<WebView::HeadlessWebView> view = Test::create_view();
};

}

TEST_CASE(screen_wake_lock_cross_site_playback)
{
    Playback test { "localhost"sv };
    test.play_frame();
    test.command("pause"sv, 0);
    test.expect_released();
    test.changes.clear();
    test.play_frame();
    test.command("finish"sv, 0);
    test.expect_released();
}

TEST_CASE(screen_wake_lock_local_playback)
{
    Playback test { "127.0.0.1"sv };
    VERIFY(&test.frame() == &test.view->page());
    for (auto target : { Optional<size_t> {}, Optional<size_t> { 0 } }) {
        test.command("play"sv, target);
        test.expect_held();
        test.command("pause"sv, target);
        test.expect_released();
        test.changes.clear();
    }
}

TEST_CASE(screen_wake_lock_two_remote_frames)
{
    for (auto second_site : { "localhost"sv, "other.localhost"sv }) {
        Playback test { "localhost"sv, second_site };
        VERIFY(&test.frame(1) != &test.view->page());
        VERIFY((&test.frame() == &test.frame(1)) == (second_site == "localhost"sv));
        test.play_frame();
        test.command("play"sv, 1);
        test.expect_held();
        test.command("pause"sv, 0);
        test.expect_held();
        test.command("pause"sv, 1);
        test.expect_released();
    }
}

TEST_CASE(screen_wake_lock_local_and_remote_playback)
{
    Playback test { "localhost"sv };
    for (bool local_stops_first : { true, false }) {
        test.play_frame();
        test.command("play"sv);
        test.expect_held();
        Optional<size_t> local;
        Optional<size_t> remote { 0 };
        test.command("pause"sv, local_stops_first ? local : remote);
        test.expect_held();
        test.command("pause"sv, local_stops_first ? remote : local);
        test.expect_released();
        test.changes.clear();
    }
}

TEST_CASE(screen_wake_lock_frame_removed)
{
    Playback test { "localhost"sv, "other.localhost"sv };
    test.play_frame();
    test.command("play"sv, 1);
    test.expect_held();

    test.view->run_javascript("document.querySelector('iframe').remove()"_string);
    VERIFY(Test::spin_until([&] { return test.view->traversable().children().size() == 1; }));
    test.expect_held();

    test.view->run_javascript("document.querySelector('iframe').remove()"_string);
    EXPECT(Test::spin_until([&] { return test.view->traversable().children().is_empty(); }));
    test.expect_released();
}

TEST_CASE(screen_wake_lock_frame_navigated)
{
    Playback test { "localhost"sv };
    test.play_frame();
    test.view->run_javascript("const f = document.querySelector('iframe'); f.onload = () => document.title = 'away'; f.src = '/away'"_string);
    VERIFY(Test::spin_until([&] { return test.title == "away"sv; }));
    test.expect_released();
}

TEST_CASE(screen_wake_lock_frame_process_lost)
{
    Playback test { "localhost"sv };
    test.play_frame();
    NonnullRefPtr<WebView::WebContentPage> page = test.frame();
    VERIFY(page->client().pid() != test.view->web_content_pid());
    MUST(Core::System::kill(page->client().pid(), SIGKILL));
    VERIFY(Test::spin_until([&] { return !page->is_open(); }));
    test.expect_released();
}

TEST_CASE(screen_wake_lock_tab_navigation)
{
    Playback test { "localhost"sv };
    test.play_frame();
    test.view->reload();
    VERIFY(Test::spin_until([&] { return test.loads == 3; }));
    test.expect_released();
    test.changes.clear();
    test.play_frame();
    test.view->load_from_browser_ui(test.server.url("other.localhost"sv, "/away"sv));
    VERIFY(Test::spin_until([&] { return test.loads == 4; }));
    test.expect_released();
}

TEST_CASE(screen_wake_lock_tab_process_lost)
{
    Playback test { "localhost"sv };
    test.play_frame();
    bool crashed = false;
    test.view->on_web_content_crashed = [&](auto) { crashed = true; };
    MUST(Core::System::kill(test.view->web_content_pid(), SIGKILL));
    VERIFY(Test::spin_until([&] { return crashed; }));
    test.expect_released();
}

TEST_CASE(screen_wake_lock_representing_page_after_crash)
{
    Playback test { "localhost"sv };
    test.play_frame();
    NonnullRefPtr<WebView::WebContentPage> page = test.frame();
    auto frame_pid = page->client().pid();
    VERIFY(frame_pid != test.view->web_content_pid());

    OwnPtr<WebView::HeadlessWebView> popup;
    test.view->on_new_web_view = [&](auto, auto, WebView::CanonicalTraversable& traversable) {
        popup = WebView::HeadlessWebView::create_child(*test.view, traversable);
        return popup->handle();
    };
    auto url = test.server.url("localhost"sv, "/popup"sv);
    test.view->run_javascript(MUST(String::formatted("window.open('{}')", url)));
    VERIFY(Test::spin_until([&] { return popup && !popup->is_loading() && popup->traversable().active_document().creation_url() == url; }));
    VERIFY(popup->web_content_pid() == frame_pid);
    EXPECT_EQ(test.changes.size(), 1u);

    // Keep the frame's process from reporting the release before the view handles the parent process's crash.
    bool crashed = false;
    test.view->on_web_content_crashed = [&](auto) { crashed = true; };
    MUST(Core::System::kill(frame_pid, SIGSTOP));
    MUST(Core::System::kill(test.view->web_content_pid(), SIGKILL));
    EXPECT(Test::spin_until([&] { return crashed; }));
    test.expect_released();
    MUST(Core::System::kill(frame_pid, SIGCONT));

    VERIFY(page->is_open());
    EXPECT(test.view->traversable().is_representing_page(*page));
    EXPECT(!test.view->traversable().page_hosts_any(*page));
    wait_for_page_messages(*page);
    test.expect_released();
}

TEST_CASE(screen_wake_lock_tab_visibility)
{
    Playback test { "localhost"sv };
    test.play_frame();
    test.view->set_system_visibility_state(Web::HTML::VisibilityState::Hidden);
    test.expect_released();
    test.changes.clear();
    test.view->set_system_visibility_state(Web::HTML::VisibilityState::Visible);
    test.expect_held();
    test.command("pause"sv, 0);
    test.expect_released();
}

TEST_CASE(screen_wake_lock_tab_closed)
{
    Playback test { "localhost"sv };
    test.play_frame();
    bool closed = false;
    test.view->on_close = [&] { closed = true; };
    test.view->force_close();
    VERIFY(Test::spin_until([&] { return closed; }));
    test.expect_released();
}
