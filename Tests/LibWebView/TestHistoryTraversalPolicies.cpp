/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/Array.h>
#include <AK/HashMap.h>
#include <AK/StringBuilder.h>
#include <LibCore/System.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/WebView/ConsoleOutput.h>
#include <LibWebView/CanonicalNavigation.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CookieJar.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/WebContentClient.h>

// What a tab displays, and what its history says, after traversals that something gets in the way of.
//
// A test whose comment starts with "Today:" is a baseline. It describes what happens, and doesn't mean that it should.
// The other tests describe what has to happen.

namespace {

// Starting a browser takes far longer than most of these tests, so they share one. Each test has a tab and a server of
// its own.
struct SharedBrowser {
    AK_ALLOC_WITH_KMALLOC;

    SharedBrowser()
        : application(MUST(environment.create_application()))
    {
    }

    Test::HeadlessTestEnvironment environment { "HistoryTraversalPolicies"sv };
    NonnullOwnPtr<Test::HeadlessApplication> application;
};

OwnPtr<SharedBrowser> s_browser;

class HistoryTest {
public:
    HistoryTest()
        : m_server([this](StringView path) { return respond(path); })
        , m_view(Test::create_view())
    {
        s_browser->environment.restart_timeout();
        m_view->on_load_finish = [this](auto const&) { ++m_loads; };
        wait_for("the initial load"sv, [&] { return m_loads > 0; });
        m_view->on_console_message = [this](WebView::ConsoleOutput output) {
            auto const* log = output.output.get_pointer<WebView::ConsoleLog>();
            if (!log || log->arguments.size() != 2 || !log->arguments[0].is_string() || !log->arguments[1].is_string())
                return;
            if (log->arguments[0].as_string() == MUST(String::formatted("report {}", m_reports_requested)))
                m_report = log->arguments[1].as_string().to_byte_string();
        };
        m_view->start_sending_console_output(true, false);
    }

    WebView::HeadlessWebView& view() { return *m_view; }
    WebView::CanonicalTraversable& traversable() { return m_view->traversable(); }

    void serve(ByteString path, ByteString body) { m_pages.set(move(path), { .body = move(body) }); }
    void serve_no_content(ByteString path) { m_pages.set(move(path), { .status = "204 No Content"sv }); }

    // Requests for the path wait until release().
    void hold(ByteString path) { m_pages.ensure(move(path)).hold = true; }
    void release()
    {
        for (auto& page : m_pages)
            page.value.hold = false;
        m_server.send_held_responses();
    }
    void release(StringView path)
    {
        m_pages.find(path)->value.hold = false;
        m_server.send_held_responses(path);
    }

    size_t requests_for(StringView path) const { return m_requests.get(path).value_or(0); }
    void wait_for_request(StringView path, size_t requests_before)
    {
        wait_for(path, [&] { return requests_for(path) > requests_before; });
    }

    URL::URL url(StringView path, StringView host = "127.0.0.1"sv) const { return m_server.url(host, path); }

    void load(StringView path, StringView host = "127.0.0.1"sv)
    {
        auto loads_before = m_loads;
        m_view->load_from_browser_ui(url(path, host));
        wait_for(path, [&] { return m_loads > loads_before; });
        settle();
    }

    // A page can set and see cookies while its script keeps it from handling messages from the browser. The tests share a
    // cookie jar, and cookies are for every port of a host, so each test has names of its own. A server's port wouldn't do
    // for that, as a later server may get the same one.
    String cookie_name(StringView name) const { return MUST(String::formatted("{}-{}", name, m_id)); }
    void set_cookie(StringView name)
    {
        HTTP::Cookie::ParsedCookie cookie { .name = cookie_name(name), .value = "1"_string };
        cookie_jar().set_cookie(url("/"sv), cookie, HTTP::Cookie::Source::Http, {}, HTTP::Cookie::SameSiteContext::same_site());
    }
    void wait_for_cookie(StringView name)
    {
        wait_for(name, [&] { return cookie_jar().get_named_cookie(url("/"sv), cookie_name(name)).has_value(); });
    }

    void press(int delta) { m_view->traverse_the_history_by_delta(delta); }
    void traverse(int delta)
    {
        press(delta);
        settle();
    }

    // Has a traversal wait for the server's answer for the path.
    void press_and_wait_for_request(int delta, StringView path)
    {
        auto requests_before = requests_for(path);
        press(delta);
        wait_for_request(path, requests_before);
    }

    // Runs the steps in the page, with these in scope: frame(i) is the page's i-th frame, and navigated(i, steps) waits
    // for the load that the steps start in it.
    void run(StringView steps) { m_view->run_javascript(script(steps)); }
    void run_and_wait(StringView steps)
    {
        evaluate_async(ByteString::formatted("{}; return 'done';", steps));
    }
    ByteString evaluate(StringView expression) { return evaluate_async(ByteString::formatted("return {};", expression)); }

    void load_in_frame(size_t index, StringView path)
    {
        run_and_wait(ByteString::formatted("await navigated({}, () => frame({}).location.href = '{}')", index, index, path));
        settle();
    }

    // Waits until the tab has no navigation or history step under way, and its page and the frames in it have loaded.
    void settle()
    {
        do {
            wait_for("the tab to settle"sv, [&] { return is_settled(); });
            // The frames of a page load after the traversal to it, and hold back its readiness. The browser isn't told of
            // that for a page that was stopped, so the page is asked. What the page asked the browser for before it
            // answers may have started something else.
            evaluate_async(R"~~~(
                while (document.readyState !== "complete")
                    await new Promise(resolve => document.addEventListener("readystatechange", resolve, { once: true }));
            )~~~"sv);
        } while (!is_settled());
    }

    bool is_settled() const
    {
        return !traversable().has_pending_history_steps() && !traversable().has_uncommitted_navigation() && !m_view->is_loading();
    }

    void flush_queue()
    {
        bool over = false;
        traversable().append_history_queue_steps([&](auto promise) {
            over = true;
            promise->resolve({});
        });
        wait_for("the history queue"sv, [&] { return over; });
    }

    // Has everything that's queued from here on wait until the promise resolves.
    NonnullRefPtr<Core::Promise<Empty>> hold_queue()
    {
        RefPtr<Core::Promise<Empty>> held;
        traversable().append_history_queue_steps([&](auto promise) { held = move(promise); });
        wait_for("the history queue"sv, [&] { return !!held; });
        return held.release_nonnull();
    }

    // The page that runs scripts in the tab, and its frames: "/page /frame /frame". The server titles each page with its
    // path. A document that has another page's location is "/page(/location)".
    ByteString displayed()
    {
        return evaluate("[window, ...Array.from(frames)].map(({ document: { title }, location: { pathname, hash } }) => (title && title !== pathname ? `${title}(${pathname}${hash})` : pathname + hash)).join(' ')"sv);
    }

    // Whether the page and its frames are what the history has at its current step.
    bool displays_current_step()
    {
        auto const& history = traversable().session_history();
        auto visits = this->visits();
        auto current_visit = visits.view().split_view(" | "sv)[history.current_used_step_index()];
        auto displayed = this->displayed();
        if (displayed == current_visit)
            return true;
        warnln("Displays {}, not {}. Steps: {}", displayed, current_visit, visits);
        return false;
    }

    // The address, position and buttons that the browser shows: "/page 2/3 back forward".
    ByteString controls() const
    {
        StringBuilder builder;
        builder.appendff("{} {}/{}", path_of(m_view->url()), traversable().effective_current_session_history_step_index() + 1, traversable().session_history().used_step_count());
        if (m_view->can_navigate_back())
            builder.append(" back"sv);
        if (m_view->can_navigate_forward())
            builder.append(" forward"sv);
        return builder.to_byte_string();
    }

    // The entry of the tab and of each of its frames, at each step of the history: "/page /frame | /page#a /frame".
    ByteString visits() const
    {
        StringBuilder builder;
        auto const& history = traversable().session_history();
        auto append = [&](WebView::CanonicalNavigable const& navigable, i32 step) {
            auto const* entry = history.get_the_target_history_entry(navigable, step);
            builder.append(entry ? path_of(entry->url) : ByteString { "-"sv });
        };
        for (auto step : history.used_steps()) {
            if (!builder.is_empty())
                builder.append(" | "sv);
            append(traversable(), step);
            for (auto const& child : traversable().children()) {
                builder.append(' ');
                append(*child, step);
            }
        }
        return builder.to_byte_string();
    }

    void wait_for(StringView what, Function<bool()> condition)
    {
        if (!Test::spin_until(move(condition))) {
            warnln("Timed out waiting for {}", what);
            VERIFY_NOT_REACHED();
        }
    }

private:
    struct Page {
        StringView status { "200 OK"sv };
        ByteString body {};
        bool hold { false };
    };

    WebView::CanonicalTraversable const& traversable() const { return m_view->traversable(); }

    WebView::CookieJar& cookie_jar() { return *m_view->page().client().session().cookie_jar; }

    static ByteString path_of(URL::URL const& url)
    {
        if (url.scheme() == "about"sv)
            return url.serialize().to_byte_string();
        auto path = url.serialize_path().to_byte_string();
        return url.fragment().has_value() ? ByteString::formatted("{}#{}", path, *url.fragment()) : path;
    }

    static String script(StringView steps)
    {
        return MUST(String::formatted(R"~~~((async () => {{
            const frame = index => document.querySelectorAll("iframe")[index].contentWindow;
            const navigated = (index, steps) => new Promise(resolve => {{
                const iframe = document.querySelectorAll("iframe")[index];
                const previousDocument = iframe.contentDocument;
                // The load event for the previous document may still be queued.
                iframe.addEventListener("load", () => {{
                    if (iframe.contentDocument !== previousDocument)
                        resolve();
                }});
                steps();
            }});
            {};
        }})())~~~",
            steps));
    }

    ByteString evaluate_async(StringView steps)
    {
        m_report = {};
        auto id = ++m_reports_requested;
        // The steps run in a function of their own, so that they can return a value and declare names.
        m_view->run_javascript(script(ByteString::formatted(R"~~~(
            let result;
            try {{ result = await (async () => {{ {} }})(); }} catch (error) {{ result = `threw ${{error}}`; }}
            console.log("report {}", String(result));
        )~~~",
            steps, id)));
        wait_for(steps, [&] { return m_report.has_value(); });
        return m_report.release_value();
    }

    Test::PageResponse respond(StringView path)
    {
        m_requests.set(path, requests_for(path) + 1);
        auto page = m_pages.get(path).value_or({});
        if (page.status != "200 OK"sv)
            return { .status = page.status, .hold = page.hold };
        m_body = ByteString::formatted("<!DOCTYPE html><title>{}</title>{}", path, page.body);
        return { .body = m_body, .hold = page.hold };
    }

    static inline size_t s_next_id { 0 };

    size_t const m_id { s_next_id++ };
    Test::PageServer m_server;
    NonnullOwnPtr<WebView::HeadlessWebView> m_view;
    HashMap<ByteString, Page> m_pages;
    HashMap<ByteString, size_t> m_requests;
    size_t m_loads { 0 };
    size_t m_reports_requested { 0 };
    Optional<ByteString> m_report;
    ByteString m_body;
};

}

TEST_SETUP
{
    s_browser = make<SharedBrowser>();
}

TEST_TEARDOWN
{
    s_browser = nullptr;
}

// Going back from 127.0.0.1 to a page of the other host has another process display it.
static constexpr Array hosts { "127.0.0.1"sv, "localhost"sv };

// Goes back with navigation.back(), and has window.outcome tell what becomes of its promises. A press during the load fires
// no navigateerror event, as the traversal's navigate event is over by then.
static constexpr auto navigation_back_with_outcome = R"~~~(
    window.outcome = [];
    window.key = navigation.entries()[navigation.currentEntry.index - 1].key;
    navigation.onnavigateerror = ({ error }) => outcome.push(`navigateerror ${error.name}`);
    window.first = navigation.back();
    first.committed.catch(error => outcome.push(`committed ${error.name}`));
    first.finished.catch(error => outcome.push(`finished ${error.name}`));
)~~~"sv;

// The page is /page, and its frames go from /f1 to /f2, and from /g1 to /g2.
static void load_page_with_two_frames(HistoryTest& test)
{
    test.serve("/page", "<iframe src=/f1></iframe><iframe src=/g1></iframe>");
    test.load("/page"sv);
    test.load_in_frame(0, "/f2"sv);
    test.load_in_frame(1, "/g2"sv);
    EXPECT_EQ(test.displayed(), "/page /f2 /g2"sv);
    EXPECT_EQ(test.controls(), "/page 3/3 back"sv);
    EXPECT_EQ(test.visits(), "/page /f1 /g1 | /page /f2 /g1 | /page /f2 /g2"sv);
}

TEST_CASE(back_that_the_page_holds_to_a_step_of_its_frame)
{
    // The page's entry is in the steps of its frame as well. The back goes on to the step it was for.
    HistoryTest test;
    test.serve("/page", "<iframe src=/f1></iframe>");
    test.load("/page"sv);
    test.load_in_frame(0, "/f2"sv);
    test.load_in_frame(0, "/f3"sv);
    test.run_and_wait("history.pushState(null, '', '#pushed')"sv);
    test.settle();
    EXPECT_EQ(test.controls(), "/page#pushed 4/4 back"sv);

    test.run_and_wait("navigation.addEventListener('navigate', event => event.intercept({ precommitHandler: () => new Promise(resolve => { window.commit = resolve; }) }), { once: true })"sv);
    test.run("history.back()"sv);
    test.wait_for("the page to hold the back"sv, [&] { return test.evaluate("typeof window.commit"sv) == "function"sv; });
    test.run("commit()"sv);
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f3"sv);
    EXPECT_EQ(test.controls(), "/page 3/4 back forward"sv);
}

TEST_CASE(frames_go_back_and_forward)
{
    HistoryTest test;
    load_page_with_two_frames(test);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/page /f2 /g1"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/page /f1 /g1"sv);
    EXPECT_EQ(test.controls(), "/page 1/3 forward"sv);
    test.traverse(2);
    EXPECT_EQ(test.displayed(), "/page /f2 /g2"sv);
    EXPECT_EQ(test.controls(), "/page 3/3 back"sv);
}

TEST_CASE(push_in_a_frame_of_a_page_that_a_back_got_no_document_for)
{
    HistoryTest test;
    test.serve("/b", "<iframe src=/g></iframe>");
    test.load("/a"sv);
    test.load("/b"sv);
    test.serve_no_content("/a");
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/b /g"sv);

    test.run_and_wait("frame(0).history.pushState(null, '', '#pushed')"sv);
    test.settle();
    EXPECT_EQ(test.displayed(), "/b /g#pushed"sv);
    EXPECT_EQ(test.visits(), "/a - | /b /g | /b /g#pushed"sv);
    EXPECT_EQ(test.controls(), "/b 3/3 back"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/b /g"sv);
    test.traverse(1);
    EXPECT_EQ(test.displayed(), "/b /g#pushed"sv);
}

TEST_CASE(fragment_navigation_in_a_frame_of_a_page_that_a_back_got_no_document_for)
{
    HistoryTest test;
    test.serve("/b", "<iframe src=/g></iframe>");
    test.load("/a"sv);
    test.load("/b"sv);
    test.serve_no_content("/a");
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/b /g"sv);

    test.run_and_wait("frame(0).location.hash = 'pushed'"sv);
    test.settle();
    EXPECT_EQ(test.displayed(), "/b /g#pushed"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/b /g"sv);
}

TEST_CASE(push_in_a_frame_of_a_page_that_a_forward_got_no_document_for)
{
    HistoryTest test;
    test.serve("/a", "<iframe src=/f></iframe>");
    test.load("/a"sv);
    test.load("/b"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/a /f"sv);
    test.serve_no_content("/b");
    test.traverse(1);
    EXPECT_EQ(test.displayed(), "/a /f"sv);

    test.run_and_wait("frame(0).history.pushState(null, '', '#pushed')"sv);
    test.settle();
    EXPECT_EQ(test.displayed(), "/a /f#pushed"sv);
    EXPECT_EQ(test.visits(), "/a /f | /a /f#pushed"sv);
    EXPECT_EQ(test.controls(), "/a 2/2 back"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/a /f"sv);
    test.traverse(1);
    EXPECT_EQ(test.displayed(), "/a /f#pushed"sv);
}

// Partial failures.

TEST_CASE(back_that_one_of_two_frames_gets_no_document_for)
{
    // The frame that got no document stays as it was. The traversal's step becomes the current one, and traversing to a
    // step with that entry requests it again.
    HistoryTest test;
    load_page_with_two_frames(test);
    test.serve_no_content("/g1");
    test.traverse(-2);
    EXPECT_EQ(test.displayed(), "/page /f1 /g2"sv);
    EXPECT_EQ(test.controls(), "/page 1/3 forward"sv);

    auto requests = test.requests_for("/g1"sv);
    test.traverse(1);
    EXPECT_EQ(test.displayed(), "/page /f2 /g2"sv);
    EXPECT_EQ(test.controls(), "/page 2/3 back forward"sv);
    EXPECT_EQ(test.requests_for("/g1"sv), requests + 1);
    test.traverse(1);
    EXPECT_EQ(test.displayed(), "/page /f2 /g2"sv);
    EXPECT_EQ(test.controls(), "/page 3/3 back"sv);
}

// The second frame gets no document for a traversal to the first step, which has /g1 for it, and the server has one from
// then on.
static void load_page_with_a_frame_that_a_back_got_no_document_for(HistoryTest& test)
{
    load_page_with_two_frames(test);
    test.serve_no_content("/g1");
    test.traverse(-2);
    test.serve("/g1", {});
    EXPECT_EQ(test.displayed(), "/page /f1 /g2"sv);
    EXPECT_EQ(test.controls(), "/page 1/3 forward"sv);
}

TEST_CASE(forward_after_one_of_two_frames_got_no_document)
{
    HistoryTest test;
    load_page_with_a_frame_that_a_back_got_no_document_for(test);
    auto requests = test.requests_for("/g1"sv);
    test.traverse(1);
    EXPECT_EQ(test.displayed(), "/page /f2 /g1"sv);
    EXPECT_EQ(test.controls(), "/page 2/3 back forward"sv);
    EXPECT_EQ(test.requests_for("/g1"sv), requests + 1);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/page /f1 /g1"sv);
    EXPECT_EQ(test.requests_for("/g1"sv), requests + 1);
}

TEST_CASE(writes_in_another_frame_than_the_one_that_got_no_document)
{
    // They aren't about the entry that the frame got no document for, so they don't request it.
    HistoryTest test;
    load_page_with_a_frame_that_a_back_got_no_document_for(test);
    auto requests = test.requests_for("/g1"sv);
    test.run_and_wait("frame(0).history.pushState(null, '', '#x')"sv);
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f1#x /g2"sv);
    EXPECT_EQ(test.evaluate("frame(1).history.length"sv), "2"sv);
    test.run_and_wait("frame(0).history.replaceState(null, '', '#y')"sv);
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f1#y /g2"sv);
    test.load_in_frame(0, "/f3"sv);
    EXPECT_EQ(test.displayed(), "/page /f3 /g2"sv);
    test.run_and_wait("await new Promise(resolve => { document.querySelector('iframe').onload = resolve; frame(0).location.reload(); })"sv);
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f3 /g2"sv);
    EXPECT_EQ(test.requests_for("/g1"sv), requests);
    EXPECT_EQ(test.visits(), "/page /f1 /g1 | /page /f1#y /g1 | /page /f3 /g1"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/page /f1#y /g1"sv);
}

TEST_CASE(push_in_the_frame_that_got_no_document)
{
    HistoryTest test;
    load_page_with_a_frame_that_a_back_got_no_document_for(test);
    auto requests = test.requests_for("/g1"sv);
    test.run_and_wait("frame(1).history.pushState(null, '', '#x')"sv);
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f1 /g2#x"sv);
    EXPECT_EQ(test.controls(), "/page 2/2 back"sv);
    EXPECT_EQ(test.requests_for("/g1"sv), requests);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/page /f1 /g1"sv);
    test.traverse(1);
    EXPECT_EQ(test.displayed(), "/page /f1 /g2#x"sv);
}

TEST_CASE(replace_state_in_the_frame_that_got_no_document)
{
    HistoryTest test;
    load_page_with_a_frame_that_a_back_got_no_document_for(test);
    auto requests = test.requests_for("/g1"sv);
    for (auto fragment : { "x"sv, "y"sv }) {
        test.run_and_wait(ByteString::formatted("frame(1).history.replaceState(null, '', '#{}')", fragment));
        test.settle();
        EXPECT_EQ(test.displayed(), ByteString::formatted("/page /f1 /g2#{}", fragment));
    }
    EXPECT_EQ(test.controls(), "/page 1/3 forward"sv);
    EXPECT_EQ(test.requests_for("/g1"sv), requests);
    EXPECT_EQ(test.visits(), "/page /f1 /g1 | /page /f2 /g1 | /page /f2 /g2#y"sv);
    test.traverse(1);
    EXPECT_EQ(test.displayed(), "/page /f2 /g1"sv);
    test.traverse(1);
    EXPECT_EQ(test.displayed(), "/page /f2 /g2#y"sv);
}

TEST_CASE(reload_of_the_frame_that_got_no_document)
{
    // Today: the reload goes to /g1, which the tab's step has for the frame, and not to the page that the frame displays.
    HistoryTest test;
    load_page_with_a_frame_that_a_back_got_no_document_for(test);
    auto requests = test.requests_for("/g1"sv);
    test.run("frame(1).location.reload()"sv);
    test.wait_for_request("/g1"sv, requests);
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f1 /g1"sv);
    EXPECT_EQ(test.controls(), "/page 1/3 forward"sv);
}

TEST_CASE(new_frame_beside_the_one_that_got_no_document)
{
    HistoryTest test;
    load_page_with_a_frame_that_a_back_got_no_document_for(test);
    auto requests = test.requests_for("/g1"sv);
    test.run_and_wait("await new Promise(resolve => { const frame = document.createElement('iframe'); frame.src = '/h'; frame.onload = resolve; document.body.append(frame); })"sv);
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f1 /g2 /h"sv);
    test.run_and_wait("document.querySelectorAll('iframe')[2].remove()"sv);
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f1 /g2"sv);
    EXPECT_EQ(test.requests_for("/g1"sv), requests);
}

TEST_CASE(frame_is_removed_as_its_frames_are_created)
{
    // The history steps for the new frames are under way when the frames go. Each of them ends once.
    HistoryTest test;
    test.serve("/outer", "<iframe onload='parent.parent.loaded()'></iframe><iframe onload='parent.parent.loaded()'></iframe><iframe></iframe>");
    test.load("/a"sv);
    // The page removes the frame at a point that the steps reach in most of the loads only.
    for (int i = 0; i < 30; ++i) {
        test.load("/page"sv);
        test.run_and_wait(R"~~~(
            const outer = document.createElement("iframe");
            outer.src = "/outer";
            await new Promise(resolve => {
                let loads = 0;
                window.loaded = () => {
                    if (++loads != 2)
                        return;
                    outer.remove();
                    resolve();
                };
                document.body.append(outer);
            });
        )~~~"sv);
        test.settle();
        EXPECT_EQ(test.displayed(), "/page"sv);
    }
}

TEST_CASE(back_that_the_page_gets_no_document_for)
{
    // The next press asks for the same entry again, as the tab is still where it was.
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.load("/c"sv);
    test.serve_no_content("/b");
    for (int i = 0; i < 2; ++i) {
        auto requests = test.requests_for("/b"sv);
        test.traverse(-1);
        EXPECT_EQ(test.requests_for("/b"sv), requests + 1);
        EXPECT_EQ(test.displayed(), "/c"sv);
        EXPECT_EQ(test.controls(), "/c 3/3 back"sv);
    }
    test.serve("/b", {});
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/b"sv);
    EXPECT_EQ(test.controls(), "/b 2/3 back forward"sv);
}

TEST_CASE(forward_that_the_page_gets_no_document_for)
{
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.traverse(-1);
    test.serve_no_content("/b");
    test.traverse(1);
    EXPECT_EQ(test.displayed(), "/a"sv);
    EXPECT_EQ(test.controls(), "/a 1/2 forward"sv);
}

TEST_CASE(back_of_script_that_the_page_gets_no_document_for)
{
    for (auto host_of_a : hosts) {
        HistoryTest test;
        test.load("/a"sv, host_of_a);
        test.load("/b"sv);
        test.serve_no_content("/a");
        auto requests = test.requests_for("/a"sv);
        test.run_and_wait("window.popstates = 0; addEventListener('popstate', () => ++popstates)"sv);
        test.run("history.back()"sv);
        test.wait_for_request("/a"sv, requests);
        test.settle();
        EXPECT_EQ(test.displayed(), "/b"sv);
        EXPECT_EQ(test.evaluate("`${popstates} ${history.length}`"sv), "0 2"sv);
        EXPECT_EQ(test.controls(), "/b 2/2 back"sv);
    }
}

TEST_CASE(navigation_back_that_the_page_gets_no_document_for)
{
    // Today: the promises stay pending. Another call gets promises of its own.
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.serve_no_content("/a");
    auto requests = test.requests_for("/a"sv);
    test.run(navigation_back_with_outcome);
    test.run("first.finished.then(() => outcome.push('finished'))"sv);
    test.wait_for_request("/a"sv, requests);
    test.settle();
    EXPECT_EQ(test.evaluate("outcome.join()"sv), ""sv);
    EXPECT_EQ(test.displayed(), "/b"sv);
    EXPECT_EQ(test.controls(), "/b 2/2 back"sv);
    test.serve("/a", {});
    test.hold("/a");
    EXPECT_EQ(test.evaluate("navigation.traverseTo(key).committed !== first.committed"sv), "true"sv);
    test.release();
    test.wait_for("/a"sv, [&] { return test.view().url().serialize_path() == "/a"sv; });
    test.settle();
    EXPECT_EQ(test.displayed(), "/a"sv);
}

TEST_CASE(back_that_the_only_changing_frame_gets_no_document_for)
{
    // Today: the tab stays at its step, as with a page that gets no document.
    HistoryTest test;
    load_page_with_two_frames(test);
    test.serve_no_content("/g1");
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/page /f2 /g2"sv);
    EXPECT_EQ(test.controls(), "/page 3/3 back"sv);
    EXPECT_EQ(test.evaluate("frame(1).history.length"sv), "3"sv);
    test.run_and_wait("frame(1).history.pushState(null, '', '#pushed')"sv);
    test.settle();
    EXPECT_EQ(test.visits(), "/page /f1 /g1 | /page /f2 /g1 | /page /f2 /g2 | /page /f2 /g2#pushed"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/page /f2 /g2"sv);
}

TEST_CASE(back_to_a_page_that_a_frame_gets_no_document_for)
{
    // Today: the page is displayed with an initial about:blank in the frame, and finishes loading.
    HistoryTest test;
    test.serve("/a", "<iframe src=/f></iframe>");
    test.load("/a"sv);
    test.load("/b"sv);
    test.serve_no_content("/f");
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/a blank"sv);
    EXPECT_EQ(test.controls(), "/a 1/2 forward"sv);
    test.traverse(1);
    EXPECT_EQ(test.displayed(), "/b"sv);
}

TEST_CASE(back_that_gets_no_document_leaves_the_page_as_it_was)
{
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.serve_no_content("/a");
    test.run_and_wait("window.popstates = 0; addEventListener('popstate', () => ++popstates)"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/b"sv);
    EXPECT_EQ(test.evaluate("popstates"sv), "0"sv);
    EXPECT_EQ(test.controls(), "/b 2/2 back"sv);
}

TEST_CASE(stop_while_one_of_two_frames_waits_for_a_back)
{
    // Today: a stop of the tab doesn't end a traversal that only its frames load for. It goes on once the server answers.
    HistoryTest test;
    load_page_with_two_frames(test);
    test.hold("/g1");
    test.press_and_wait_for_request(-2, "/g1"sv);
    test.wait_for("the first frame"sv, [&] { return test.displayed() == "/page /f1 /g2"sv; });
    test.view().stop_loading();
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f1 /g1"sv);
    EXPECT_EQ(test.controls(), "/page 1/3 forward"sv);
}

TEST_CASE(stop_while_the_page_waits_for_a_back)
{
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.hold("/a");
    test.press_and_wait_for_request(-1, "/a"sv);
    EXPECT_EQ(test.controls(), "/b 1/2 forward"sv);
    test.view().stop_loading();
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/b"sv);
    EXPECT_EQ(test.controls(), "/b 2/2 back"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/a"sv);
    EXPECT_EQ(test.controls(), "/a 1/2 forward"sv);
}

// After a traversal that got no document.

static void go_back_to_no_content(HistoryTest& test)
{
    test.load("/a"sv);
    test.load("/b"sv);
    test.serve_no_content("/a");
    test.traverse(-1);
    test.run_and_wait("document.documentElement.id = 'old'"sv);
}

TEST_CASE(script_reload_after_a_back_that_got_no_document)
{
    HistoryTest test;
    go_back_to_no_content(test);
    auto requests = test.requests_for("/b"sv);
    test.run("location.reload()"sv);
    test.wait_for_request("/b"sv, requests);
    test.settle();
    EXPECT_EQ(test.displayed(), "/b"sv);
    EXPECT_EQ(test.evaluate("document.documentElement.id"sv), ""sv);
}

TEST_CASE(browser_reload_after_a_back_that_got_no_document)
{
    HistoryTest test;
    go_back_to_no_content(test);
    auto requests = test.requests_for("/b"sv);
    test.view().reload();
    test.wait_for_request("/b"sv, requests);
    test.settle();
    EXPECT_EQ(test.displayed(), "/b"sv);
    EXPECT_EQ(test.evaluate("document.documentElement.id"sv), ""sv);
}

TEST_CASE(location_replace_after_a_back_that_got_no_document)
{
    HistoryTest test;
    go_back_to_no_content(test);
    test.run("location.replace('/c')"sv);
    test.wait_for("the replacement"sv, [&] { return test.displayed() == "/c"sv; });
    test.settle();
    EXPECT_EQ(test.view().url(), test.url("/c"sv));
}

TEST_CASE(new_frame_after_a_back_that_got_no_document)
{
    HistoryTest test;
    go_back_to_no_content(test);
    test.run_and_wait("await new Promise(resolve => { const element = document.createElement('iframe'); element.src = '/f'; element.onload = resolve; document.body.append(element); })"sv);
    test.settle();
    EXPECT_EQ(test.displayed(), "/b /f"sv);
}

TEST_CASE(push_after_a_back_that_got_no_document)
{
    HistoryTest test;
    go_back_to_no_content(test);
    test.run_and_wait("history.pushState(null, '', '#pushed')"sv);
    test.settle();
    EXPECT_EQ(test.displayed(), "/b#pushed"sv);
    EXPECT_EQ(test.visits(), "/a | /b | /b#pushed"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/b"sv);
}

TEST_CASE(replace_state_after_a_back_that_got_no_document)
{
    HistoryTest test;
    go_back_to_no_content(test);
    test.run_and_wait("history.replaceState(null, '', '#replaced')"sv);
    test.settle();
    EXPECT_EQ(test.displayed(), "/b#replaced"sv);
    EXPECT_EQ(test.visits(), "/a | /b#replaced"sv);
    EXPECT_EQ(test.controls(), "/b#replaced 2/2 back"sv);
}

TEST_CASE(navigation_after_a_back_that_got_no_document)
{
    HistoryTest test;
    go_back_to_no_content(test);
    test.load("/c"sv);
    EXPECT_EQ(test.visits(), "/a | /b | /c"sv);
    EXPECT_EQ(test.controls(), "/c 3/3 back"sv);
}

// Entries that are cleared or replaced while a traversal to them, or away from them, is under way.

TEST_CASE(push_during_a_slow_forward)
{
    // The push clears what is ahead of the page. The page that the user or script asked for still loads, and comes after
    // what the push made.
    for (auto host_of_b : hosts) {
        for (auto by_script : { false, true }) {
            for (auto write : { "history.pushState(null, '', '#pushed')"sv, "location.hash = 'pushed'"sv }) {
                HistoryTest test;
                test.load("/x"sv);
                test.load("/a"sv);
                test.load("/b"sv, host_of_b);
                test.load("/c"sv);
                test.traverse(-2);
                test.hold("/b");
                auto requests = test.requests_for("/b"sv);
                if (by_script)
                    test.run("history.forward()"sv);
                else
                    test.press(1);
                test.wait_for_request("/b"sv, requests);
                test.run_and_wait(write);
                test.release();
                test.settle();
                EXPECT_EQ(test.displayed(), "/b"sv);
                EXPECT_EQ(test.controls(), "/b 4/4 back"sv);
                EXPECT_EQ(test.visits(), "/x | /a | /a#pushed | /b"sv);
                test.traverse(-1);
                EXPECT_EQ(test.displayed(), "/a#pushed"sv);
                test.traverse(1);
                EXPECT_EQ(test.displayed(), "/b"sv);
            }
        }
    }
}

TEST_CASE(pushes_during_a_slow_forward_by_two)
{
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.load("/c"sv);
    test.traverse(-2);
    test.hold("/c");
    test.press_and_wait_for_request(2, "/c"sv);
    test.run_and_wait("for (const fragment of ['#1', '#2', '#3']) history.pushState(null, '', fragment)"sv);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/c"sv);
    EXPECT_EQ(test.controls(), "/c 5/5 back"sv);
    EXPECT_EQ(test.visits(), "/a | /a#1 | /a#2 | /a#3 | /c"sv);
}

TEST_CASE(pushes_during_a_slow_back_that_evict_its_target)
{
    // The history only keeps the newest steps. The target was behind the page, so it doesn't come after the pushes.
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.hold("/a");
    test.press_and_wait_for_request(-1, "/a"sv);
    test.run_and_wait("for (let i = 0; i < 60; ++i) history.pushState(null, '', `#${i}`)"sv);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/b#59"sv);
    EXPECT_EQ(test.controls(), "/b#59 50/50 back"sv);
}

TEST_CASE(push_and_back_of_script_during_a_slow_forward)
{
    // The second traversal goes back from the page that the first one went to.
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.traverse(-1);
    test.hold("/b");
    auto requests = test.requests_for("/b"sv);
    test.run("history.forward(); history.pushState(null, '', '#pushed'); history.back()"sv);
    test.wait_for_request("/b"sv, requests);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/a#pushed"sv);
    EXPECT_EQ(test.controls(), "/a#pushed 2/3 back forward"sv);
    EXPECT_EQ(test.visits(), "/a | /a#pushed | /b"sv);
}

TEST_CASE(push_in_the_task_that_goes_forward_within_the_document)
{
    // Nothing loads, and the push clears the entry before the traversal gets there.
    HistoryTest test;
    test.load("/x"sv);
    test.load("/a"sv);
    test.run_and_wait("history.pushState(null, '', '#1'); history.pushState(null, '', '#2')"sv);
    test.settle();
    test.traverse(-1);
    test.run("history.forward(); history.pushState(null, '', '#pushed')"sv);
    test.settle();
    EXPECT_EQ(test.displayed(), "/a#pushed"sv);
    EXPECT_EQ(test.controls(), "/a#pushed 4/4 back"sv);
    EXPECT_EQ(test.visits(), "/x | /a | /a#1 | /a#pushed"sv);
}

TEST_CASE(push_during_a_slow_navigation_forward)
{
    // The frame's document is replaced by the one that the traversal loads, as it is without a push.
    for (auto pushes : { false, true }) {
        HistoryTest test;
        load_page_with_two_frames(test);
        test.traverse(-2);
        test.hold("/f2");
        auto requests = test.requests_for("/f2"sv);
        test.run(R"~~~(
            window.outcome = [];
            const { committed, finished } = frame(0).navigation.forward();
            committed.then(() => outcome.push('committed'), error => outcome.push(`committed ${error.name}`));
            finished.then(() => outcome.push('finished'), error => outcome.push(`finished ${error.name}`));
        )~~~"sv);
        test.wait_for_request("/f2"sv, requests);
        if (pushes)
            test.run_and_wait("frame(0).history.pushState(null, '', '#pushed')"sv);
        test.release();
        test.settle();
        EXPECT_EQ(test.displayed(), "/page /f2 /g1"sv);
        EXPECT_EQ(test.evaluate("outcome.join()"sv), ""sv);
    }
}

TEST_CASE(push_in_another_frame_during_a_slow_forward)
{
    HistoryTest test;
    load_page_with_two_frames(test);
    test.traverse(-2);
    test.hold("/f2");
    test.press_and_wait_for_request(1, "/f2"sv);
    test.run_and_wait("frame(1).history.pushState(null, '', '#pushed')"sv);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f2 /g1#pushed"sv);
    EXPECT_EQ(test.visits(), "/page /f1 /g1 | /page /f1 /g1#pushed | /page /f2 /g1#pushed"sv);
    EXPECT_EQ(test.controls(), "/page 3/3 back"sv);
}

TEST_CASE(push_during_a_back_leaves_the_controls_with_the_page)
{
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.hold("/a");
    test.press_and_wait_for_request(-1, "/a"sv);
    test.run_and_wait("history.pushState(null, '', '#pushed')"sv);
    test.release();
    test.settle();
    EXPECT(test.displays_current_step());
    // The traversal goes on, and the push's entry stays in the history.
    EXPECT_EQ(test.displayed(), "/a"sv);
    EXPECT_EQ(test.visits(), "/a | /b | /b#pushed"sv);
    EXPECT_EQ(test.controls(), "/a 1/3 forward"sv);
    test.traverse(2);
    EXPECT_EQ(test.displayed(), "/b#pushed"sv);
}

TEST_CASE(replace_state_during_a_back)
{
    // Today: the entry that the traversal leaves is replaced, and the traversal goes on.
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.hold("/a");
    test.press_and_wait_for_request(-1, "/a"sv);
    test.run_and_wait("history.replaceState(null, '', '#replaced')"sv);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/a"sv);
    EXPECT_EQ(test.visits(), "/a | /b#replaced"sv);
    EXPECT_EQ(test.controls(), "/a 1/2 forward"sv);
}

TEST_CASE(frame_push_during_a_back_of_the_page_leaves_the_controls_with_the_page)
{
    HistoryTest test;
    test.serve("/b", "<iframe src=/g></iframe>");
    test.load("/a"sv);
    test.load("/b"sv);
    test.hold("/a");
    test.press_and_wait_for_request(-1, "/a"sv);
    test.run_and_wait("frame(0).history.pushState(null, '', '#pushed')"sv);
    test.release();
    test.settle();
    EXPECT(test.displays_current_step());
    EXPECT_EQ(test.displayed(), "/a"sv);
    EXPECT_EQ(test.visits(), "/a | /b | /b"sv);
    EXPECT_EQ(test.controls(), "/a 1/3 forward"sv);
}

TEST_CASE(frame_push_during_a_back_of_another_frame)
{
    // https://github.com/whatwg/html/issues/12576
    // The frame that pushed goes back to what the traversal's step has for it.
    HistoryTest test;
    load_page_with_two_frames(test);
    test.traverse(-1);
    test.hold("/f1");
    test.press_and_wait_for_request(-1, "/f1"sv);
    test.run_and_wait("frame(1).history.pushState(null, '', '#pushed')"sv);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f1 /g1"sv);
    EXPECT_EQ(test.visits(), "/page /f1 /g1 | /page /f2 /g1 | /page /f2 /g1#pushed"sv);
    EXPECT_EQ(test.controls(), "/page 1/3 forward"sv);
}

TEST_CASE(frame_push_during_a_back_of_a_sandboxed_frame)
{
    // A sandboxed frame may not navigate the other frame, so its traversal doesn't take the push of that one back.
    HistoryTest test;
    test.serve("/page", "<iframe sandbox='allow-scripts allow-same-origin' src=/f1></iframe><iframe src=/g1></iframe>");
    test.load("/page"sv);
    test.load_in_frame(0, "/f2"sv);
    test.hold("/f1");
    auto requests = test.requests_for("/f1"sv);
    test.run("frame(0).history.back()"sv);
    test.wait_for_request("/f1"sv, requests);
    test.run_and_wait("frame(1).history.pushState(null, '', '#pushed')"sv);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f2 /g1#pushed"sv);
    EXPECT_EQ(test.visits(), "/page /f1 /g1 | /page /f2 /g1 | /page /f2 /g1#pushed"sv);
    EXPECT_EQ(test.controls(), "/page 3/3 back"sv);
}

TEST_CASE(push_after_one_of_two_frames_went_back)
{
    // The first frame displays what the traversal's step has for it, so the push follows that step.
    for (size_t pushing_frame : { 0, 1 }) {
        HistoryTest test;
        load_page_with_two_frames(test);
        test.hold("/g1");
        test.press_and_wait_for_request(-2, "/g1"sv);
        test.wait_for("the first frame"sv, [&] { return test.displayed() == "/page /f1 /g2"sv; });
        test.run_and_wait(ByteString::formatted("frame({}).history.pushState(null, '', '#pushed')", pushing_frame));
        test.release();
        test.settle();
        if (pushing_frame == 0) {
            // The step after the push has /g1 for the second frame too.
            EXPECT_EQ(test.displayed(), "/page /f1#pushed /g1"sv);
            EXPECT_EQ(test.visits(), "/page /f1 /g1 | /page /f1#pushed /g1"sv);
        } else {
            // Today: the push ends the load of the second frame, which doesn't go back.
            EXPECT_EQ(test.displayed(), "/page /f1 /g2#pushed"sv);
            EXPECT_EQ(test.visits(), "/page /f1 /g1 | /page /f1 /g2#pushed"sv);
        }
        EXPECT_EQ(test.controls(), "/page 2/2 back"sv);
        test.traverse(-1);
        EXPECT_EQ(test.displayed(), "/page /f1 /g1"sv);
    }
}

TEST_CASE(push_in_the_task_that_goes_back)
{
    // https://github.com/LadybirdBrowser/ladybird/issues/20562
    HistoryTest test;
    test.load("/a"sv);
    test.run_and_wait("history.pushState(null, '', '#1')"sv);
    test.settle();
    test.run_and_wait("history.back(); history.pushState(null, '', '#pushed')"sv);
    test.settle();
    EXPECT_EQ(test.displayed(), "/a"sv);
    EXPECT_EQ(test.visits(), "/a | /a#1 | /a#pushed"sv);
    EXPECT_EQ(test.controls(), "/a 1/3 forward"sv);
    test.run_and_wait("history.pushState(null, '', '#next')"sv);
    test.settle();
    EXPECT_EQ(test.visits(), "/a | /a#next"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/a"sv);
    EXPECT_EQ(test.evaluate("navigation.currentEntry.url === location.href"sv), "true"sv);
}

TEST_CASE(push_right_after_script_goes_back)
{
    // https://github.com/LadybirdBrowser/ladybird/issues/20562
    HistoryTest test;
    test.load("/a"sv);
    for (auto fragment : { "1"sv, "2"sv, "3"sv }) {
        test.run_and_wait(ByteString::formatted("history.pushState(null, '', '#{}')", fragment));
        test.settle();
    }
    test.run_and_wait("history.back(); history.pushState(null, '', '#pushed')"sv);
    test.settle();
    test.run_and_wait("history.go(-2); location.hash = 'later'"sv);
    test.settle();
    test.run_and_wait("history.back(); await new Promise(resolve => setTimeout(resolve, 0)); history.pushState(null, '', '#last')"sv);
    test.settle();
    EXPECT_EQ(test.evaluate("navigation.currentEntry.url === location.href"sv), "true"sv);
}

// The page and the browser agree on the history of a page without frames, before and after another write.
static void expect_the_page_and_its_history_to_agree(HistoryTest& test)
{
    auto expect_agreement = [&] {
        EXPECT(test.displays_current_step());
        auto steps = test.traversable().session_history().used_steps().size();
        auto index = test.traversable().session_history().current_used_step_index();
        EXPECT_EQ(test.evaluate("[history.length, navigation.entries().length, navigation.currentEntry.index, navigation.currentEntry.url === location.href].join()"sv), ByteString::formatted("{0},{0},{1},true", steps, index));
    };
    expect_agreement();
    test.run_and_wait("history.pushState(null, '', '#next')"sv);
    test.settle();
    expect_agreement();
    test.traverse(-1);
    expect_agreement();
}

// Keeps the page busy for a number of tasks after it asks for a traversal, so that in one of them, the browser's word to
// switch to the entry arrives while the page is still at the one before. Then the page writes to its history.
static void write_while_a_switch_is_on_its_way(HistoryTest& test, StringView traversal, int tasks, StringView writes)
{
    test.run_and_wait(ByteString::formatted(R"~~~(
        const channel = new MessageChannel();
        {};
        for (let i = 0; i < {}; ++i) {{
            await new Promise(resolve => {{ channel.port1.onmessage = resolve; channel.port2.postMessage(0); }});
            for (const start = performance.now(); performance.now() - start < 10;);
        }}
        {};
    )~~~",
        traversal, tasks, writes));
    test.settle();
}

static constexpr Array writes_and_the_fragments_they_add {
    "history.pushState(null, '', '#x')"sv,
    "location.hash = 'x'"sv,
    "history.pushState(null, '', '#w'); history.pushState(null, '', '#x')"sv,
    "history.pushState(null, '', '#w'); history.replaceState(null, '', '#x')"sv,
};

TEST_CASE(push_while_a_switch_to_the_entry_before_is_on_its_way)
{
    // https://github.com/LadybirdBrowser/ladybird/issues/20562
    // If the page pushes before it switches, the entry is ahead of the one that it switches to.
    for (auto writes : writes_and_the_fragments_they_add) {
        HistoryTest test;
        for (int tasks = 0; tasks < 6; ++tasks) {
            test.load("/a"sv);
            test.run_and_wait("history.pushState(null, '', '#1')"sv);
            test.settle();
            write_while_a_switch_is_on_its_way(test, "history.back()"sv, tasks, writes);
            EXPECT(test.visits().ends_with("/a#x"sv));
            expect_the_page_and_its_history_to_agree(test);
        }
    }
}

TEST_CASE(push_while_a_switch_to_the_entry_after_is_on_its_way)
{
    // If the page pushes before it switches, that clears the entry to switch to.
    for (auto writes : writes_and_the_fragments_they_add) {
        HistoryTest test;
        for (int tasks = 0; tasks < 6; ++tasks) {
            test.load("/a"sv);
            test.run_and_wait("history.pushState(null, '', '#1')"sv);
            test.settle();
            test.traverse(-1);
            write_while_a_switch_is_on_its_way(test, "history.forward()"sv, tasks, writes);
            EXPECT_EQ(test.displayed(), "/a#x"sv);
            EXPECT(test.visits().ends_with("/a#x"sv));
            expect_the_page_and_its_history_to_agree(test);
        }
    }
}

TEST_CASE(replace_state_while_a_switch_is_on_its_way)
{
    HistoryTest test;
    for (int tasks = 0; tasks < 6; ++tasks) {
        test.load("/a"sv);
        test.run_and_wait("history.pushState(null, '', '#1')"sv);
        test.settle();
        write_while_a_switch_is_on_its_way(test, "history.back()"sv, tasks, "history.replaceState(null, '', '#x')"sv);
        EXPECT(test.visits().ends_with("/a | /a#x"sv) || test.visits().ends_with("/a#x | /a#1"sv));
        expect_the_page_and_its_history_to_agree(test);
    }
}

// Frames that display an entry the history has no more.

static void detach_the_entry_of_the_first_frame(HistoryTest& test)
{
    load_page_with_two_frames(test);
    test.serve_no_content("/f1");
    test.traverse(-2);
    EXPECT_EQ(test.displayed(), "/page /f2 /g1"sv);
    test.run_and_wait("frame(1).history.pushState(null, '', '#pushed')"sv);
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f2 /g1#pushed"sv);
    EXPECT_EQ(test.visits(), "/page /f1 /g1 | /page /f1 /g1#pushed"sv);
}

TEST_CASE(push_in_a_frame_with_a_detached_entry)
{
    // Today: the push changes the frame's location only. The history doesn't get the entry.
    HistoryTest test;
    detach_the_entry_of_the_first_frame(test);
    test.run_and_wait("frame(0).history.pushState(null, '', '#lost')"sv);
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f2#lost /g1#pushed"sv);
    EXPECT_EQ(test.visits(), "/page /f1 /g1 | /page /f1 /g1#pushed"sv);
    EXPECT_EQ(test.controls(), "/page 2/2 back"sv);
}

TEST_CASE(replace_state_in_a_frame_with_a_detached_entry)
{
    // Today: as with a push, only the frame's location changes.
    HistoryTest test;
    detach_the_entry_of_the_first_frame(test);
    test.run_and_wait("frame(0).history.replaceState(null, '', '#lost')"sv);
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f2#lost /g1#pushed"sv);
    EXPECT_EQ(test.visits(), "/page /f1 /g1 | /page /f1 /g1#pushed"sv);
}

TEST_CASE(navigation_in_a_frame_with_a_detached_entry)
{
    // Today: a navigation to another document gets an entry.
    HistoryTest test;
    detach_the_entry_of_the_first_frame(test);
    test.load_in_frame(0, "/f3"sv);
    EXPECT_EQ(test.displayed(), "/page /f3 /g1#pushed"sv);
    EXPECT_EQ(test.visits(), "/page /f1 /g1 | /page /f1 /g1#pushed | /page /f3 /g1#pushed"sv);
    EXPECT_EQ(test.controls(), "/page 3/3 back"sv);
}

TEST_CASE(back_with_a_frame_with_a_detached_entry)
{
    // A traversal to the entry that the frame got no document for requests it again.
    HistoryTest test;
    detach_the_entry_of_the_first_frame(test);
    test.serve("/f1", {});
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/page /f1 /g1"sv);
    EXPECT_EQ(test.controls(), "/page 1/2 forward"sv);
}

// Identities of the navigation API's entries.

static constexpr auto entries_of_first_frame = "frame(0).navigation.entries().map(({ key, id }) => `${key}/${id}`).join(' ')"sv;

TEST_CASE(navigation_api_identities_across_other_frames_pushes)
{
    HistoryTest test;
    load_page_with_two_frames(test);
    auto entries = test.evaluate(entries_of_first_frame);
    EXPECT_EQ(entries.split(' ').size(), 2uz);
    test.traverse(-1);
    test.run_and_wait("frame(1).history.pushState(null, '', '#pushed')"sv);
    test.settle();
    test.run_and_wait("history.pushState(null, '', '#top')"sv);
    test.settle();
    EXPECT_EQ(test.evaluate(entries_of_first_frame), entries);

    // Going back to the first entry of another document, and forward, keeps both.
    test.traverse(-3);
    EXPECT_EQ(test.displayed(), "/page /f1 /g1"sv);
    EXPECT_EQ(test.evaluate(entries_of_first_frame), entries);
    test.traverse(3);
    EXPECT_EQ(test.displayed(), "/page#top /f2 /g1#pushed"sv);
    EXPECT_EQ(test.evaluate(entries_of_first_frame), entries);
}

TEST_CASE(navigation_api_identities_across_replace_and_clear)
{
    HistoryTest test;
    load_page_with_two_frames(test);
    test.traverse(-1);
    auto entries = test.evaluate(entries_of_first_frame).split(' ');
    VERIFY(entries.size() == 2);
    test.run_and_wait("frame(0).history.replaceState(null, '', '#replaced')"sv);
    test.settle();
    auto replaced_entries = test.evaluate(entries_of_first_frame).split(' ');
    VERIFY(replaced_entries.size() == 2);
    EXPECT_EQ(replaced_entries[0], entries[0]);
    EXPECT_EQ(replaced_entries[1].split('/')[0], entries[1].split('/')[0]);
    EXPECT_NE(replaced_entries[1], entries[1]);

    // Today: a frame isn't told that another one's push cleared its second entry. Only once it's loaded again, its list has
    // the entries that are left.
    test.traverse(-1);
    test.run_and_wait("frame(1).history.pushState(null, '', '#pushed')"sv);
    test.settle();
    EXPECT_EQ(test.visits(), "/page /f1 /g1 | /page /f1 /g1#pushed"sv);
    EXPECT_EQ(test.evaluate(entries_of_first_frame), ByteString::join(' ', replaced_entries));
    test.load("/other"sv);
    test.traverse(-1);
    EXPECT_EQ(test.evaluate(entries_of_first_frame), entries[0]);
}

// Frames of a page that a traversal loads again.

TEST_CASE(back_to_a_page_restores_its_frames)
{
    HistoryTest test;
    load_page_with_two_frames(test);
    auto entries = test.evaluate(entries_of_first_frame);
    test.load("/other"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/page /f2 /g2"sv);
    EXPECT_EQ(test.controls(), "/page 3/4 back forward"sv);
    EXPECT_EQ(test.evaluate(entries_of_first_frame), entries);
    EXPECT_EQ(test.evaluate("navigation.currentEntry.index + ' ' + frame(0).navigation.currentEntry.index + ' ' + frame(1).navigation.currentEntry.index"sv), "0 1 1"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/page /f2 /g1"sv);

    // To a step in the middle of the page's.
    test.traverse(2);
    EXPECT_EQ(test.displayed(), "/other"sv);
    test.traverse(-2);
    EXPECT_EQ(test.displayed(), "/page /f2 /g1"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/page /f1 /g1"sv);
}

TEST_CASE(back_to_a_page_restores_frames_in_frames)
{
    HistoryTest test;
    test.serve("/outer", "<iframe src=/i1></iframe>");
    test.serve("/page", "<iframe src=/outer></iframe>");
    test.load("/page"sv);
    test.run_and_wait("await new Promise(resolve => { frame(0).document.querySelector('iframe').addEventListener('load', resolve, { once: true }); frame(0).frames[0].location.href = '/i2'; })"sv);
    test.settle();
    test.load("/other"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/page /outer"sv);
    EXPECT_EQ(test.evaluate("frame(0).frames[0].location.pathname"sv), "/i2"sv);
    test.traverse(-1);
    EXPECT_EQ(test.evaluate("frame(0).frames[0].location.pathname"sv), "/i1"sv);
    EXPECT_EQ(test.controls(), "/page 1/3 forward"sv);
}

TEST_CASE(back_to_a_page_whose_frames_are_different)
{
    // Today: a frame gets the history of the one that was at its place in the page, whatever its src attribute says.
    HistoryTest test;
    load_page_with_two_frames(test);
    test.load("/other"sv);
    test.serve("/page", "<iframe src=/new></iframe><iframe src=/f1></iframe><iframe src=/g1></iframe>");
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/page /f2 /g2 /g1"sv);
}

TEST_CASE(back_to_a_page_with_fewer_frames)
{
    // Today: the steps of a frame that's gone stay, and stepping through them changes nothing.
    HistoryTest test;
    load_page_with_two_frames(test);
    test.load("/other"sv);
    test.serve("/page", "<iframe src=/f1></iframe>");
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/page /f2"sv);
    EXPECT_EQ(test.controls(), "/page 3/4 back forward"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/page /f2"sv);
    EXPECT_EQ(test.controls(), "/page 2/4 back forward"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/page /f1"sv);
}

TEST_CASE(reload_drops_the_histories_of_frames)
{
    // Today: a reload of the page starts its frames over, and their steps are gone.
    HistoryTest test;
    load_page_with_two_frames(test);
    auto requests = test.requests_for("/page"sv);
    test.view().reload();
    test.wait_for_request("/page"sv, requests);
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f1 /g1"sv);
    EXPECT_EQ(test.controls(), "/page 1/1"sv);
}

TEST_CASE(removing_a_frame_drops_its_steps)
{
    // Today: the browser hears of the removal later than the queue is done with what came before it.
    HistoryTest test;
    load_page_with_two_frames(test);
    test.run_and_wait("document.querySelector('iframe').remove()"sv);
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /g2"sv);
    test.wait_for("the frame's removal"sv, [&] { return test.traversable().children().size() == 1; });
    test.settle();
    EXPECT_EQ(test.visits(), "/page /g1 | /page /g2"sv);
    EXPECT_EQ(test.controls(), "/page 2/2 back"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/page /g1"sv);
}

// The limit of 50 steps.

TEST_CASE(history_limit_keeps_the_entry_of_an_idle_frame)
{
    HistoryTest test;
    load_page_with_two_frames(test);
    auto entries = test.evaluate(entries_of_first_frame).split(' ');
    test.run_and_wait("for (let i = 0; i < 60; ++i) frame(1).history.pushState(null, '', `#${i}`)"sv);
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f2 /g2#59"sv);
    EXPECT_EQ(test.controls(), "/page 50/50 back"sv);
    EXPECT_EQ(test.evaluate("history.length"sv), "50"sv);
    // Today: the first entry of the idle frame is gone from the history, and the frame sees that at once.
    EXPECT_EQ(test.evaluate(entries_of_first_frame), entries[1]);

    test.traverse(-49);
    EXPECT_EQ(test.displayed(), "/page /f2 /g2#10"sv);
    EXPECT_EQ(test.controls(), "/page 1/50 forward"sv);
    test.traverse(49);
    EXPECT_EQ(test.displayed(), "/page /f2 /g2#59"sv);

    test.load("/other"sv);
    test.traverse(-1);
    EXPECT_EQ(test.controls(), "/page 49/50 back forward"sv);
    EXPECT_EQ(test.evaluate(entries_of_first_frame), entries[1]);
}

// Presses of the browser's buttons, with something between or during them.

TEST_CASE(frame_push_between_two_queued_backs)
{
    HistoryTest test;
    test.serve("/page", "<iframe src=/f></iframe>");
    test.load("/page"sv);
    test.run_and_wait("history.pushState(null, '', '#1')"sv);
    test.settle();
    test.run_and_wait("history.pushState(null, '', '#2')"sv);
    test.settle();

    auto earlier_steps = test.hold_queue();
    test.press(-1);
    test.run_and_wait("frame(0).history.pushState(null, '', '#pushed')"sv);
    test.press(-1);
    earlier_steps->resolve({});
    test.settle();
    // The second press goes back from the step that the first one was to reach. The frame's new entry is still ahead.
    EXPECT(test.displays_current_step());
    EXPECT_EQ(test.displayed(), "/page /f"sv);
    EXPECT(test.visits().contains("/f#pushed"sv));
    EXPECT(test.view().can_navigate_forward());
}

TEST_CASE(frame_push_between_a_loading_back_and_another_back)
{
    HistoryTest test;
    test.serve("/c", "<iframe src=/f></iframe>");
    test.load("/a"sv);
    test.load("/b"sv);
    test.load("/c"sv);
    test.hold("/b");
    test.press_and_wait_for_request(-1, "/b"sv);
    test.run_and_wait("frame(0).history.pushState(null, '', '#pushed')"sv);
    test.press(-1);
    test.release();
    test.settle();
    EXPECT(test.displays_current_step());
    EXPECT_EQ(test.displayed(), "/a"sv);
    EXPECT_EQ(test.controls(), "/a 1/4 forward"sv);
}

TEST_CASE(frame_navigation_between_a_loading_back_and_another_back)
{
    HistoryTest test;
    test.serve("/page", "<iframe src=/f1></iframe><iframe src=/g1></iframe>");
    test.load("/page"sv);
    test.load_in_frame(0, "/f2"sv);
    test.load_in_frame(0, "/f3"sv);
    test.hold("/f2");
    test.press_and_wait_for_request(-1, "/f2"sv);
    test.run("frame(1).location.href = '/g2'"sv);
    // The server hasn't answered for /f2.
    test.wait_for("the other frame's navigation"sv, [&] { return test.displayed() == "/page /f3 /g2"sv; });
    test.press(-1);
    test.release();
    test.settle();
    // The second press goes back from the step that the first one was to reach. The other frame's new entry is still ahead.
    EXPECT(test.displays_current_step());
    EXPECT_EQ(test.displayed(), "/page /f1 /g1"sv);
    EXPECT_EQ(test.controls(), "/page 1/4 forward"sv);
    test.traverse(3);
    EXPECT_EQ(test.displayed(), "/page /f3 /g2"sv);
}

TEST_CASE(press_after_a_queued_push)
{
    // The frame switches while the page pushes an entry, which is recorded once the frame has, and before the press.
    HistoryTest test;
    test.serve("/f2", "<script>addEventListener('pagehide', () => { const request = new XMLHttpRequest(); request.open('GET', '/unloading', false); request.send(); })</script>");
    test.serve("/page", "<iframe src=/f1></iframe>");
    test.hold("/unloading");
    test.load("/a"sv);
    test.load("/page"sv);
    test.load_in_frame(0, test.url("/f2"sv, "localhost"sv).serialize().to_byte_string());
    test.press_and_wait_for_request(-1, "/unloading"sv);
    test.run_and_wait("history.pushState(null, '', '#pushed')"sv);
    test.press(-1);
    EXPECT(test.controls().ends_with(" 1/3 forward"sv));
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/a"sv);
    EXPECT_EQ(test.controls(), "/a 1/3 forward"sv);
    test.traverse(2);
    EXPECT_EQ(test.displayed(), "/page#pushed /f1"sv);
}

TEST_CASE(press_after_a_queued_reload_of_script)
{
    // The reload waits for the traversal. The press replaces what it would reload, so it doesn't run.
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.load("/c"sv);
    test.hold("/b");
    test.press_and_wait_for_request(-1, "/b"sv);
    auto requests_for_a = test.requests_for("/a"sv);
    auto requests_for_c = test.requests_for("/c"sv);
    test.run_and_wait("location.reload()"sv);
    test.press(-1);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/a"sv);
    EXPECT_EQ(test.controls(), "/a 1/3 forward"sv);
    EXPECT_EQ(test.requests_for("/a"sv), requests_for_a + 1);
    EXPECT_EQ(test.requests_for("/c"sv), requests_for_c);
}

static void serve_page_that_unloads_slowly(HistoryTest& test, StringView host_of_b)
{
    test.serve("/c", "<script>addEventListener('pagehide', () => { const request = new XMLHttpRequest(); request.open('GET', '/wait', false); request.send(); })</script>");
    test.hold("/wait");
    test.load("/a"sv);
    test.load("/b"sv, host_of_b);
    test.load("/c"sv);
}

TEST_CASE(browser_reload_and_a_press_while_the_page_unloads_for_a_back)
{
    // Both are queued while /c unloads. The press is the last thing that the user does.
    HistoryTest test;
    serve_page_that_unloads_slowly(test, "127.0.0.1"sv);
    test.press_and_wait_for_request(-1, "/wait"sv);
    test.view().reload();
    test.press(-1);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/a"sv);
    EXPECT_EQ(test.controls(), "/a 1/3 forward"sv);
}

TEST_CASE(presses_in_a_row_while_the_page_unloads_for_a_back)
{
    HistoryTest test;
    serve_page_that_unloads_slowly(test, "127.0.0.1"sv);
    test.press_and_wait_for_request(-1, "/wait"sv);
    test.press(-1);
    EXPECT_EQ(test.controls(), "/c 1/3 forward"sv);
    test.press(1);
    EXPECT_EQ(test.controls(), "/c 2/3 back forward"sv);
    test.press(1);
    EXPECT_EQ(test.controls(), "/c 3/3 back"sv);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/c"sv);
    EXPECT_EQ(test.controls(), "/c 3/3 back"sv);
}

TEST_CASE(back_from_a_page_that_unloads_slowly)
{
    for (auto host_of_b : hosts) {
        HistoryTest test;
        serve_page_that_unloads_slowly(test, host_of_b);
        test.press_and_wait_for_request(-1, "/wait"sv);
        test.release();
        test.settle();
        EXPECT_EQ(test.displayed(), "/b"sv);
        EXPECT_EQ(test.controls(), "/b 2/3 back forward"sv);
    }
}

TEST_CASE(back_while_the_page_unloads_for_a_back)
{
    for (auto host_of_b : hosts) {
        HistoryTest test;
        serve_page_that_unloads_slowly(test, host_of_b);
        test.press_and_wait_for_request(-1, "/wait"sv);
        test.press(-1);
        test.release();
        test.settle();
        EXPECT_EQ(test.displayed(), "/a"sv);
        EXPECT_EQ(test.controls(), "/a 1/3 forward"sv);
    }
}

TEST_CASE(forward_while_the_page_unloads_for_a_back)
{
    for (auto host_of_b : hosts) {
        HistoryTest test;
        serve_page_that_unloads_slowly(test, host_of_b);
        test.press_and_wait_for_request(-1, "/wait"sv);
        test.press(1);
        test.release();
        test.settle();
        EXPECT_EQ(test.displayed(), "/c"sv);
        EXPECT_EQ(test.controls(), "/c 3/3 back"sv);
    }
}

TEST_CASE(stop_while_the_page_unloads_for_a_back)
{
    // The page is past the point of staying, so the traversal goes on. It only hears of the stop once it has unloaded: it
    // is busy until it sees a cookie, whereas one that waits for a request handles messages from the browser meanwhile.
    for (auto host_of_b : hosts) {
        HistoryTest test;
        // The limit is for when the test fails.
        auto page = ByteString::formatted(R"~~~(<script>
            addEventListener("pagehide", () => {{
                document.cookie = "{}=1; path=/";
                const start = performance.now();
                while (!document.cookie.includes("{}=") && performance.now() - start < 20000);
            }});
        </script>)~~~",
            test.cookie_name("unloading"sv), test.cookie_name("stopped"sv));
        test.serve("/c", move(page));
        test.load("/a"sv);
        test.load("/b"sv, host_of_b);
        test.load("/c"sv);
        test.press(-1);
        test.wait_for_cookie("unloading"sv);
        test.view().stop_loading();
        test.set_cookie("stopped"sv);
        test.settle();
        EXPECT_EQ(test.displayed(), "/b"sv);
        EXPECT_EQ(test.controls(), "/b 2/3 back forward"sv);
    }
}

TEST_CASE(stop_while_the_page_waits_in_its_unload_for_a_back)
{
    for (auto host_of_b : hosts) {
        HistoryTest test;
        serve_page_that_unloads_slowly(test, host_of_b);
        test.press_and_wait_for_request(-1, "/wait"sv);
        test.view().stop_loading();
        test.release();
        test.settle();
        EXPECT_EQ(test.displayed(), "/b"sv);
        EXPECT_EQ(test.controls(), "/b 2/3 back forward"sv);
        EXPECT(test.displays_current_step());
    }
}

TEST_CASE(stop_drops_a_forward_that_waits_for_the_page_to_unload)
{
    HistoryTest test;
    serve_page_that_unloads_slowly(test, "127.0.0.1"sv);
    test.press_and_wait_for_request(-1, "/wait"sv);
    test.press(1);
    EXPECT_EQ(test.controls(), "/c 3/3 back"sv);
    test.view().stop_loading();
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/b"sv);
    EXPECT_EQ(test.controls(), "/b 2/3 back forward"sv);
}

TEST_CASE(forward_while_a_frame_unloads_and_another_loads_for_a_back)
{
    // The second frame's load is canceled. The step that the press goes to has the same entry for it, so it's requested
    // again.
    HistoryTest test;
    test.serve("/f2", "<script>addEventListener('pagehide', () => { const request = new XMLHttpRequest(); request.open('GET', '/unloading', false); request.send(); })</script>");
    load_page_with_two_frames(test);
    test.hold("/g1");
    test.hold("/unloading");
    test.press_and_wait_for_request(-2, "/unloading"sv);
    auto requests = test.requests_for("/f2"sv);
    test.press(1);
    test.release("/unloading"sv);
    // The server hasn't answered for the second frame.
    test.wait_for("the first frame"sv, [&] { return test.requests_for("/f2"sv) > requests; });
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f2 /g1"sv);
    EXPECT_EQ(test.controls(), "/page 2/3 back forward"sv);
}

TEST_CASE(forward_while_a_frame_unloads_and_another_is_ready_for_a_back)
{
    // The frame that is ready hasn't begun to switch, so it keeps its page. The press goes to the step that has it.
    static constexpr auto waits_in_its_unload = "<script>addEventListener('pagehide', () => { const request = new XMLHttpRequest(); request.open('GET', '/wait', false); request.send(); })</script>"sv;
    HistoryTest test;
    test.serve("/f2", waits_in_its_unload);
    test.serve("/g2", waits_in_its_unload);
    load_page_with_two_frames(test);

    // Both frames get their documents at once, so that one is ready when the other begins to switch.
    test.hold("/f1");
    test.hold("/g1");
    auto requests_for_f1 = test.requests_for("/f1"sv);
    auto requests_for_g1 = test.requests_for("/g1"sv);
    test.press(-2);
    test.wait_for_request("/f1"sv, requests_for_f1);
    test.wait_for_request("/g1"sv, requests_for_g1);
    test.release();
    test.hold("/wait");
    test.wait_for_request("/wait"sv, 0);
    test.press(2);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f2 /g2"sv);
    EXPECT_EQ(test.controls(), "/page 3/3 back"sv);
    // Only the frame that switched left its page.
    EXPECT_EQ(test.requests_for("/wait"sv), 1u);
}

TEST_CASE(synchronous_request_gets_a_late_answer)
{
    HistoryTest test;
    test.load("/a"sv);
    test.hold("/slow");
    test.run("const request = new XMLHttpRequest(); request.open('GET', '/slow', false); try { request.send(); document.title = 'sent'; } catch (error) { document.title = error.name; }"sv);
    test.wait_for_request("/slow"sv, 0);
    test.release();
    EXPECT(Test::spin_until([&] { return test.view().title() == "sent"_utf16; }));
}

TEST_CASE(back_while_a_back_loads_a_page_with_a_frame_that_has_a_history)
{
    HistoryTest test;
    test.serve("/b", "<iframe src=/f1></iframe>");
    test.load("/a"sv);
    test.load("/b"sv);
    test.load_in_frame(0, "/f2"sv);
    test.load("/c"sv);
    test.hold("/b");
    test.press_and_wait_for_request(-1, "/b"sv);
    test.press(-1);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/b /f1"sv);
    EXPECT_EQ(test.controls(), "/b 2/4 back forward"sv);
}

TEST_CASE(back_while_a_back_loads_the_frame_of_a_page)
{
    HistoryTest test;
    test.serve("/b", "<iframe src=/f1></iframe>");
    test.load("/a"sv);
    test.load("/b"sv);
    test.load_in_frame(0, "/f2"sv);
    test.load("/c"sv);
    test.hold("/f2");
    test.press_and_wait_for_request(-1, "/f2"sv);
    test.press(-1);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/b /f1"sv);
    EXPECT_EQ(test.controls(), "/b 2/4 back forward"sv);
}

TEST_CASE(stopped_navigation_during_a_back)
{
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.load("/c"sv);
    test.hold("/b");
    test.hold("/d");
    test.press_and_wait_for_request(-1, "/b"sv);
    test.view().load_from_browser_ui(test.url("/d"sv));
    test.wait_for_request("/d"sv, 0);
    test.view().stop_loading();
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/c"sv);
    EXPECT_EQ(test.controls(), "/c 3/3 back"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/b"sv);
}

struct ScriptBack {
    StringView host_of_b;
    StringView script;
};

// The navigation API only goes to entries of the page's origin.
static constexpr Array script_backs {
    ScriptBack { "127.0.0.1"sv, "history.back()"sv },
    ScriptBack { "localhost"sv, "history.back()"sv },
    ScriptBack { "127.0.0.1"sv, "navigation.back()"sv },
};

// The tab goes from /a to /b to /c, and a script of /c goes back to /b, which the server holds.
static void start_slow_back_of_script(HistoryTest& test, StringView host_of_b, StringView script)
{
    test.load("/a"sv);
    test.load("/b"sv, host_of_b);
    test.load("/c"sv);
    test.hold("/b");
    auto requests = test.requests_for("/b"sv);
    test.run(script);
    test.wait_for_request("/b"sv, requests);
}

TEST_CASE(back_during_a_slow_back_of_script)
{
    for (auto [host_of_b, script] : script_backs) {
        HistoryTest test;
        start_slow_back_of_script(test, host_of_b, script);
        auto requests = test.requests_for("/a"sv);
        test.press(-1);
        // The server hasn't answered for /b.
        EXPECT(Test::spin_until([&] { return test.requests_for("/a"sv) > requests; }));
        test.release();
        test.settle();
        EXPECT_EQ(test.displayed(), "/a"sv);
        EXPECT_EQ(test.controls(), "/a 1/3 forward"sv);
    }
}

TEST_CASE(forward_during_a_slow_back_of_script)
{
    // The press counts from /b, so that the page stays where it is.
    for (auto [host_of_b, script] : script_backs) {
        HistoryTest test;
        start_slow_back_of_script(test, host_of_b, script);
        auto requests = test.requests_for("/c"sv);
        test.press(1);
        // The server hasn't answered for /b.
        test.flush_queue();
        EXPECT_EQ(test.displayed(), "/c"sv);
        EXPECT_EQ(test.controls(), "/c 3/3 back"sv);
        test.release();
        test.settle();
        EXPECT_EQ(test.displayed(), "/c"sv);
        EXPECT_EQ(test.controls(), "/c 3/3 back"sv);
        EXPECT_EQ(test.requests_for("/c"sv), requests);
        test.traverse(-1);
        EXPECT_EQ(test.displayed(), "/b"sv);
    }
}

TEST_CASE(step_from_the_menu_during_a_slow_back_of_script)
{
    HistoryTest test;
    start_slow_back_of_script(test, "127.0.0.1"sv, "history.back()"sv);
    auto requests = test.requests_for("/a"sv);
    test.view().traverse_the_history_to_step(test.traversable().session_history().used_steps().first());
    // The server hasn't answered for /b.
    test.wait_for_request("/a"sv, requests);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/a"sv);
    EXPECT_EQ(test.controls(), "/a 1/3 forward"sv);
}

TEST_CASE(back_rejects_the_promises_of_a_slow_navigation_back)
{
    HistoryTest test;
    start_slow_back_of_script(test, "127.0.0.1"sv, navigation_back_with_outcome);
    test.hold("/a");
    test.press_and_wait_for_request(-1, "/a"sv);
    // The server hasn't answered for either page.
    test.wait_for("the promises"sv, [&] { return test.evaluate("outcome.join()"sv) == "committed AbortError,finished AbortError"sv; });
    // Another traversal to the entry gets promises of its own.
    EXPECT_EQ(test.evaluate("(() => { const second = navigation.traverseTo(key); second.committed.catch(() => {}); second.finished.catch(() => {}); return second.committed !== first.committed && second.finished !== first.finished; })()"sv), "true"sv);
    test.release();
    test.settle();
}

TEST_CASE(traversal_as_the_promises_of_a_dropped_navigation_back_reject)
{
    // The press drops the traversal that the script asked for. Asking again as its promises reject is a new traversal.
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.load("/c"sv);
    test.hold("/b");
    auto earlier_steps = test.hold_queue();
    test.run_and_wait(R"~~~(
        window.fresh = null;
        const key = navigation.entries()[navigation.currentEntry.index - 1].key;
        const first = navigation.back();
        first.finished.catch(() => {});
        first.committed.catch(() => {
            const second = navigation.traverseTo(key);
            second.committed.catch(() => {});
            second.finished.catch(() => {});
            window.fresh = second.committed !== first.committed && second.finished !== first.finished;
        });
    )~~~"sv);
    test.press(-1);
    earlier_steps->resolve({});
    // The server hasn't answered for /b.
    test.wait_for("the promises"sv, [&] { return test.evaluate("window.fresh !== null"sv) == "true"sv; });
    EXPECT_EQ(test.evaluate("window.fresh"sv), "true"sv);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/b"sv);
    EXPECT_EQ(test.controls(), "/b 2/3 back forward"sv);
}

TEST_CASE(forward_rejects_the_promises_of_a_slow_navigation_back)
{
    HistoryTest test;
    start_slow_back_of_script(test, "127.0.0.1"sv, navigation_back_with_outcome);
    test.press(1);
    test.wait_for("the promises"sv, [&] { return test.evaluate("outcome.join()"sv) == "committed AbortError,finished AbortError"sv; });
    // Another traversal to the entry goes there.
    test.release();
    test.run("navigation.traverseTo(key)"sv);
    test.wait_for("/b"sv, [&] { return test.view().url().serialize_path() == "/b"sv; });
    test.settle();
    EXPECT_EQ(test.displayed(), "/b"sv);
    EXPECT_EQ(test.controls(), "/b 2/3 back forward"sv);
}

TEST_CASE(forward_during_a_navigation_back_that_only_a_frame_is_slow_for)
{
    // The page has reached its entry by the time of the press, which has resolved the promises.
    HistoryTest test;
    test.serve("/page", "<iframe src=/f1></iframe>");
    test.load("/page"sv);
    test.run_and_wait("history.pushState(null, '', '#pushed')"sv);
    test.load_in_frame(0, "/f2"sv);
    test.hold("/f1");
    auto requests = test.requests_for("/f1"sv);
    test.run(navigation_back_with_outcome);
    test.run("first.finished.then(() => outcome.push('finished'))"sv);
    test.wait_for_request("/f1"sv, requests);
    test.wait_for("the promises"sv, [&] { return test.evaluate("outcome.join()"sv) == "finished"sv; });
    test.press(1);
    test.release();
    test.settle();
    EXPECT_EQ(test.evaluate("outcome.join()"sv), "finished"sv);
    EXPECT_EQ(test.evaluate("location.hash"sv), "#pushed"sv);
    EXPECT_EQ(test.controls(), "/page#pushed 2/3 back forward"sv);
    EXPECT(test.displays_current_step());
}

TEST_CASE(back_during_a_slow_back_of_a_script_in_a_frame)
{
    for (auto script : { "frame(0).history.back()"sv, "frame(0).navigation.back()"sv }) {
        HistoryTest test;
        load_page_with_two_frames(test);
        test.load_in_frame(0, "/f3"sv);
        test.hold("/f2");
        auto requests = test.requests_for("/f2"sv);
        test.run(script);
        test.wait_for_request("/f2"sv, requests);
        requests = test.requests_for("/g1"sv);
        test.press(-1);
        // The server hasn't answered for the frame.
        test.wait_for_request("/g1"sv, requests);
        test.release();
        test.settle();
        EXPECT_EQ(test.displayed(), "/page /f2 /g1"sv);
        EXPECT_EQ(test.controls(), "/page 2/4 back forward"sv);
    }
}

TEST_CASE(press_while_the_page_unloads_for_a_back_of_script)
{
    for (auto [host_of_b, script] : script_backs) {
        for (auto delta : { -1, 1 }) {
            HistoryTest test;
            serve_page_that_unloads_slowly(test, host_of_b);
            test.run(script);
            test.wait_for_request("/wait"sv, 0);
            test.press(delta);
            EXPECT_EQ(test.controls(), delta < 0 ? "/c 1/3 forward"sv : "/c 3/3 back"sv);
            test.release();
            test.settle();
            EXPECT_EQ(test.displayed(), delta < 0 ? "/a"sv : "/c"sv);
            EXPECT_EQ(test.controls(), delta < 0 ? "/a 1/3 forward"sv : "/c 3/3 back"sv);
        }
    }
}

TEST_CASE(stop_drops_a_press_that_waits_for_the_page_to_unload_for_a_back_of_script)
{
    HistoryTest test;
    serve_page_that_unloads_slowly(test, "127.0.0.1"sv);
    test.run("history.back()"sv);
    test.wait_for_request("/wait"sv, 0);
    test.press(-1);
    test.view().stop_loading();
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/b"sv);
    EXPECT_EQ(test.controls(), "/b 2/3 back forward"sv);
}

TEST_CASE(back_during_three_slow_backs_of_script)
{
    // The press counts from the step that the first traversal was to reach, and the other two don't run.
    HistoryTest test;
    test.load("/z"sv);
    start_slow_back_of_script(test, "127.0.0.1"sv, "history.back(); history.back(); history.back()"sv);
    test.press(-1);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/a"sv);
    EXPECT_EQ(test.controls(), "/a 2/4 back forward"sv);
}

TEST_CASE(back_after_two_queued_backs_of_script)
{
    // Neither traversal of the script has run by the time of the press, so it counts from the page that the user sees.
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.load("/c"sv);
    test.load("/d"sv);
    auto earlier_steps = test.hold_queue();
    test.run_and_wait("history.back(); history.back()"sv);
    test.press(-1);
    earlier_steps->resolve({});
    test.settle();
    EXPECT_EQ(test.displayed(), "/c"sv);
    EXPECT_EQ(test.controls(), "/c 3/4 back forward"sv);
}

TEST_CASE(back_of_script_after_a_press)
{
    // What script asks for after the press still runs.
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.load("/c"sv);
    auto earlier_steps = test.hold_queue();
    test.press(-1);
    test.run_and_wait("history.back()"sv);
    earlier_steps->resolve({});
    test.settle();
    EXPECT_EQ(test.displayed(), "/a"sv);
    EXPECT_EQ(test.controls(), "/a 1/3 forward"sv);
}

TEST_CASE(two_slow_backs_of_script)
{
    HistoryTest test;
    test.load("/z"sv);
    start_slow_back_of_script(test, "127.0.0.1"sv, "history.back(); history.back()"sv);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/a"sv);
    EXPECT_EQ(test.controls(), "/a 2/4 back forward"sv);
}

TEST_CASE(user_action_drops_a_queued_back_of_script)
{
    // The first traversal is loading, and the second one waits for it. Neither runs once the user does something else.
    static constexpr auto script = R"~~~(
        window.outcome = [];
        history.back();
        const queued = navigation.back();
        queued.committed.catch(error => outcome.push(`committed ${error.name}`));
        queued.finished.catch(error => outcome.push(`finished ${error.name}`));
    )~~~"sv;
    {
        HistoryTest test;
        start_slow_back_of_script(test, "127.0.0.1"sv, script);
        test.view().stop_loading();
        test.wait_for("the promises"sv, [&] { return test.evaluate("outcome.join()"sv) == "committed AbortError,finished AbortError"sv; });
        test.release();
        test.settle();
        EXPECT_EQ(test.displayed(), "/c"sv);
        EXPECT_EQ(test.controls(), "/c 3/3 back"sv);
    }
    {
        HistoryTest test;
        start_slow_back_of_script(test, "127.0.0.1"sv, script);
        auto requests = test.requests_for("/c"sv);
        test.view().reload();
        test.wait_for_request("/c"sv, requests);
        test.release();
        test.settle();
        EXPECT_EQ(test.displayed(), "/c"sv);
        EXPECT_EQ(test.controls(), "/c 3/3 back"sv);
    }
    {
        HistoryTest test;
        start_slow_back_of_script(test, "127.0.0.1"sv, script);
        test.view().load_from_browser_ui(test.url("/d"sv));
        test.wait_for("/d"sv, [&] { return test.displayed() == "/d"sv; });
        test.release();
        test.settle();
        EXPECT_EQ(test.displayed(), "/d"sv);
        EXPECT_EQ(test.controls(), "/d 4/4 back"sv);
    }
}

TEST_CASE(navigation_during_a_slow_back)
{
    // The navigation doesn't wait for the traversal, and its entry follows that of the page that the user was at.
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.hold("/a");
    test.press_and_wait_for_request(-1, "/a"sv);
    test.view().load_from_browser_ui(test.url("/c"sv));
    // The server hasn't answered for /a.
    test.wait_for("/c"sv, [&] { return test.view().url() == test.url("/c"sv) && !test.traversable().has_uncommitted_navigation(); });
    test.wait_for("/c"sv, [&] { return test.displayed() == "/c"sv; });
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/c"sv);
    EXPECT_EQ(test.controls(), "/c 3/3 back"sv);
    EXPECT_EQ(test.visits(), "/a | /b | /c"sv);
}

TEST_CASE(navigation_during_a_slow_back_of_script)
{
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.hold("/a");
    auto requests = test.requests_for("/a"sv);
    test.run("history.back()"sv);
    test.wait_for_request("/a"sv, requests);
    test.view().load_from_browser_ui(test.url("/c"sv));
    // The server hasn't answered for /a.
    test.wait_for("/c"sv, [&] { return test.displayed() == "/c"sv; });
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/c"sv);
    EXPECT(test.displays_current_step());
}

TEST_CASE(navigation_during_a_slow_back_of_a_frame)
{
    HistoryTest test;
    load_page_with_two_frames(test);
    test.hold("/g1");
    test.press_and_wait_for_request(-1, "/g1"sv);
    test.view().load_from_browser_ui(test.url("/c"sv));
    // The server hasn't answered for /g1.
    test.wait_for("/c"sv, [&] { return test.displayed() == "/c"sv; });
    test.release();
    test.settle();
    EXPECT_EQ(test.controls(), "/c 4/4 back"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/page /f2 /g2"sv);
}

TEST_CASE(reload_during_a_slow_back)
{
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.hold("/a");
    test.press_and_wait_for_request(-1, "/a"sv);
    auto requests = test.requests_for("/b"sv);
    test.view().reload();
    // The server hasn't answered for /a.
    EXPECT(Test::spin_until([&] { return test.requests_for("/b"sv) > requests; }));
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/b"sv);
    EXPECT_EQ(test.controls(), "/b 2/2 back"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/a"sv);
}

TEST_CASE(reload_during_a_slow_back_of_script)
{
    for (auto [host_of_b, script] : script_backs) {
        HistoryTest test;
        start_slow_back_of_script(test, host_of_b, script);
        auto requests = test.requests_for("/c"sv);
        test.view().reload();
        // The server hasn't answered for /b.
        test.wait_for_request("/c"sv, requests);
        test.release();
        test.settle();
        EXPECT_EQ(test.displayed(), "/c"sv);
        EXPECT_EQ(test.controls(), "/c 3/3 back"sv);
        EXPECT(!test.view().is_loading());
    }
}

TEST_CASE(reload_while_the_page_unloads_for_a_back)
{
    // The page finishes the switch that it has begun, and the reload is of the page that the tab displays then.
    HistoryTest test;
    serve_page_that_unloads_slowly(test, "127.0.0.1"sv);
    test.press_and_wait_for_request(-1, "/wait"sv);
    auto requests = test.requests_for("/b"sv);
    test.view().reload();
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/b"sv);
    EXPECT_EQ(test.controls(), "/b 2/3 back forward"sv);
    EXPECT_EQ(test.requests_for("/b"sv), requests + 1);
}

TEST_CASE(reloads_in_a_row_while_the_page_unloads_for_a_back)
{
    // Both are queued while /c unloads. The second is the last thing that the user does, so the page reloads once.
    HistoryTest test;
    serve_page_that_unloads_slowly(test, "127.0.0.1"sv);
    test.press_and_wait_for_request(-1, "/wait"sv);
    auto requests = test.requests_for("/b"sv);
    test.view().reload();
    test.view().reload();
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/b"sv);
    EXPECT_EQ(test.controls(), "/b 2/3 back forward"sv);
    EXPECT_EQ(test.requests_for("/b"sv), requests + 1);
}

TEST_CASE(stop_during_a_slow_back_of_script)
{
    for (auto [host_of_b, script] : script_backs) {
        HistoryTest test;
        start_slow_back_of_script(test, host_of_b, script);
        test.view().stop_loading();
        // The server hasn't answered for /b.
        test.flush_queue();
        EXPECT_EQ(test.displayed(), "/c"sv);
        EXPECT_EQ(test.controls(), "/c 3/3 back"sv);
        test.release();
        test.settle();
        EXPECT_EQ(test.displayed(), "/c"sv);
        test.traverse(-1);
        EXPECT_EQ(test.displayed(), "/b"sv);
        EXPECT_EQ(test.controls(), "/b 2/3 back forward"sv);
    }
}

TEST_CASE(stop_rejects_the_promises_of_a_slow_navigation_back)
{
    HistoryTest test;
    start_slow_back_of_script(test, "127.0.0.1"sv, navigation_back_with_outcome);
    test.view().stop_loading();
    // The server hasn't answered for /b.
    test.wait_for("the promises"sv, [&] { return test.evaluate("outcome.join()"sv) == "committed AbortError,finished AbortError"sv; });
    test.release();
    test.settle();
}

TEST_CASE(back_in_a_frame_during_a_slow_back_in_another)
{
    HistoryTest test;
    load_page_with_two_frames(test);
    test.hold("/g1");
    test.press_and_wait_for_request(-1, "/g1"sv);
    test.press(-1);
    // The server hasn't answered for the second frame.
    EXPECT(Test::spin_until([&] { return test.displayed().starts_with("/page /f1 "sv); }));
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f1 /g1"sv);
    EXPECT_EQ(test.controls(), "/page 1/3 forward"sv);
}

// The user does something else during a slow reload.

TEST_CASE(back_during_a_slow_reload)
{
    for (auto host_of_a : hosts) {
        for (auto by_script : { false, true }) {
            HistoryTest test;
            test.load("/a"sv, host_of_a);
            test.load("/b"sv);
            test.hold("/b");
            auto requests = test.requests_for("/b"sv);
            if (by_script)
                test.run("location.reload()"sv);
            else
                test.view().reload();
            test.wait_for_request("/b"sv, requests);
            test.press(-1);
            // The server hasn't answered for /b.
            test.settle();
            EXPECT_EQ(test.displayed(), "/a"sv);
            EXPECT_EQ(test.controls(), "/a 1/2 forward"sv);
            test.release();
            test.settle();
            EXPECT_EQ(test.displayed(), "/a"sv);
            test.traverse(1);
            EXPECT_EQ(test.displayed(), "/b"sv);
        }
    }
}

TEST_CASE(back_during_a_slow_reload_of_a_frame)
{
    HistoryTest test;
    load_page_with_two_frames(test);
    test.hold("/f2");
    auto requests = test.requests_for("/f2"sv);
    test.run("frame(0).location.reload()"sv);
    test.wait_for_request("/f2"sv, requests);
    test.press(-1);
    // The server hasn't answered for /f2.
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f2 /g1"sv);
    EXPECT_EQ(test.controls(), "/page 2/3 back forward"sv);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f2 /g1"sv);
}

TEST_CASE(stop_during_a_slow_reload)
{
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.hold("/b");
    auto requests = test.requests_for("/b"sv);
    test.run("window.stays = true"sv);
    test.view().reload();
    test.wait_for_request("/b"sv, requests);
    test.view().stop_loading();
    // The server hasn't answered for /b.
    test.flush_queue();
    EXPECT(!test.view().is_loading());
    test.release();
    test.settle();
    EXPECT_EQ(test.evaluate("window.stays"sv), "true"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/a"sv);
}

// What goes on while a traversal or a reload loads. Neither holds the history queue then.

TEST_CASE(navigation_of_another_frame_during_a_slow_back)
{
    HistoryTest test;
    load_page_with_two_frames(test);
    test.load_in_frame(0, "/f3"sv);
    test.hold("/f2");
    test.press_and_wait_for_request(-1, "/f2"sv);
    test.run("frame(1).location.href = '/g3'"sv);
    // The server hasn't answered for /f2.
    test.wait_for("the other frame's navigation"sv, [&] { return test.displayed() == "/page /f3 /g3"sv; });
    EXPECT_EQ(test.visits(), "/page /f1 /g1 | /page /f2 /g1 | /page /f2 /g2 | /page /f3 /g2 | /page /f3 /g3"sv);
    EXPECT_EQ(test.controls(), "/page 3/5 back forward"sv);
    test.release();
    test.settle();
    // The navigation stays ahead of the step that the traversal goes to.
    EXPECT_EQ(test.displayed(), "/page /f2 /g2"sv);
    EXPECT_EQ(test.controls(), "/page 3/5 back forward"sv);
    test.traverse(2);
    EXPECT_EQ(test.displayed(), "/page /f3 /g3"sv);
}

TEST_CASE(navigation_of_a_frame_during_a_slow_back_of_the_page)
{
    for (auto host_of_a : hosts) {
        HistoryTest test;
        test.serve("/b", "<iframe src=/f1></iframe>");
        test.load("/a"sv, host_of_a);
        test.load("/b"sv);
        test.hold("/a");
        test.press_and_wait_for_request(-1, "/a"sv);
        test.run("frame(0).location.href = '/f2'"sv);
        // The server hasn't answered for /a.
        test.wait_for("the frame's navigation"sv, [&] { return test.displayed() == "/b /f2"sv; });
        test.release();
        test.settle();
        EXPECT_EQ(test.displayed(), "/a"sv);
        EXPECT_EQ(test.controls(), "/a 1/3 forward"sv);
        test.traverse(2);
        EXPECT_EQ(test.displayed(), "/b /f2"sv);
    }
}

TEST_CASE(navigation_of_another_frame_during_a_slow_forward)
{
    HistoryTest test;
    load_page_with_two_frames(test);
    test.traverse(-2);
    test.hold("/f2");
    test.press_and_wait_for_request(1, "/f2"sv);
    test.run("frame(1).location.href = '/g3'"sv);
    // The server hasn't answered for /f2.
    test.wait_for("the other frame's navigation"sv, [&] { return test.displayed() == "/page /f1 /g3"sv; });
    EXPECT_EQ(test.visits(), "/page /f1 /g1 | /page /f1 /g3"sv);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f2 /g3"sv);
    EXPECT_EQ(test.visits(), "/page /f1 /g1 | /page /f1 /g3 | /page /f2 /g3"sv);
    EXPECT_EQ(test.controls(), "/page 3/3 back"sv);
}

TEST_CASE(new_frame_during_a_slow_back)
{
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.hold("/a");
    test.press_and_wait_for_request(-1, "/a"sv);
    test.run("const iframe = document.createElement('iframe'); iframe.src = '/f'; document.body.append(iframe);"sv);
    // The server hasn't answered for /a.
    test.wait_for("the new frame"sv, [&] { return test.displayed() == "/b /f"sv; });
    EXPECT_EQ(test.visits(), "/a - | /b /f"sv);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/a"sv);
    EXPECT_EQ(test.controls(), "/a 1/2 forward"sv);
}

TEST_CASE(writes_during_a_slow_back_are_recorded_at_once)
{
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.hold("/a");
    test.press_and_wait_for_request(-1, "/a"sv);
    test.run("history.replaceState(null, '', '#replaced'); history.pushState(null, '', '#pushed')"sv);
    // The server hasn't answered for /a.
    test.wait_for("the writes"sv, [&] { return test.visits() == "/a | /b#replaced | /b#pushed"sv; });
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/a"sv);
    EXPECT_EQ(test.controls(), "/a 1/3 forward"sv);
}

TEST_CASE(frame_that_navigates_during_a_slow_back_does_not_ask_before_it_unloads)
{
    // The traversal asked whether it could unload the documents before it loaded, and doesn't ask again.
    HistoryTest test;
    test.serve("/b", "<iframe src=/f1></iframe>");
    test.serve("/f2", "<script>addEventListener('beforeunload', () => navigator.sendBeacon('/asked')); addEventListener('pagehide', () => navigator.sendBeacon('/unloaded'))</script>");
    test.load("/a"sv);
    test.load("/b"sv);
    test.hold("/a");
    test.press_and_wait_for_request(-1, "/a"sv);
    test.run("frame(0).location.href = '/f2'"sv);
    test.wait_for("the frame's navigation"sv, [&] { return test.displayed() == "/b /f2"sv; });
    test.release();
    test.settle();
    test.wait_for_request("/unloaded"sv, 0);
    EXPECT_EQ(test.displayed(), "/a"sv);
    EXPECT_EQ(test.requests_for("/asked"sv), 0u);
}

TEST_CASE(back_of_script_waits_for_a_slow_back_only_while_that_has_a_target)
{
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.hold("/a");
    auto requests = test.requests_for("/a"sv);
    test.run("history.back(); history.back()"sv);
    test.wait_for_request("/a"sv, requests);
    // The history only keeps the newest 50 steps, so the last push has it drop /a.
    test.run("for (let i = 1; i < 50; ++i) history.pushState(null, '', `#${i}`)"sv);
    // The server hasn't answered for /a.
    test.settle();
    EXPECT_EQ(test.displayed(), "/b#48"sv);
    EXPECT_EQ(test.controls(), "/b#48 49/50 back forward"sv);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/b#48"sv);
}

TEST_CASE(stop_after_two_backs_in_a_row)
{
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.load("/c"sv);
    test.hold("/b");
    test.press_and_wait_for_request(-1, "/b"sv);
    test.press(-1);
    EXPECT(test.controls().ends_with(" 1/3 forward"sv));
    test.view().stop_loading();
    EXPECT_EQ(test.controls(), "/c 3/3 back"sv);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/c"sv);
    EXPECT_EQ(test.controls(), "/c 3/3 back"sv);
}

TEST_CASE(presses_in_a_row_during_a_slow_back)
{
    // Each counts from the target of the one before, which has yet to start.
    HistoryTest test;
    test.load("/a"sv);
    test.load("/b"sv);
    test.load("/c"sv);
    test.load("/d"sv);
    test.hold("/c");
    test.press_and_wait_for_request(-1, "/c"sv);
    test.press(-1);
    test.press(-1);
    EXPECT(test.controls().ends_with(" 1/4 forward"sv));
    test.press(1);
    EXPECT(test.controls().ends_with(" 2/4 back forward"sv));
    // The server hasn't answered for /c.
    test.settle();
    EXPECT_EQ(test.displayed(), "/b"sv);
    EXPECT_EQ(test.controls(), "/b 2/4 back forward"sv);
}

TEST_CASE(push_during_a_slow_reload)
{
    // The reload loads the address that the page had when it was asked for. The entry that the page pushed since takes
    // that address, so the page and its entry agree.
    for (auto by_script : { false, true }) {
        HistoryTest test;
        test.load("/a"sv);
        test.load("/b"sv);
        test.hold("/b");
        auto requests = test.requests_for("/b"sv);
        if (by_script)
            test.run("location.reload()"sv);
        else
            test.view().reload();
        test.wait_for_request("/b"sv, requests);
        test.run("history.pushState('pushed', '', '/pushed')"sv);
        test.wait_for("the push"sv, [&] { return test.visits() == "/a | /b | /pushed"sv; });
        test.release();
        test.settle();
        EXPECT_EQ(test.displayed(), "/b"sv);
        EXPECT_EQ(test.evaluate("history.state"sv), "null"sv);
        EXPECT_EQ(test.evaluate("navigation.entries().indexOf(navigation.currentEntry)"sv), "2"sv);
        EXPECT_EQ(test.controls(), "/b 3/3 back"sv);
        EXPECT_EQ(test.visits(), "/a | /b | /b"sv);
        // The first press only leaves the entry that the page pushed.
        test.traverse(-1);
        EXPECT_EQ(test.displayed(), "/b"sv);
        EXPECT_EQ(test.controls(), "/b 2/3 back forward"sv);
        test.traverse(-1);
        EXPECT_EQ(test.displayed(), "/a"sv);
    }
}

TEST_CASE(close_during_a_slow_back)
{
    for (auto host_of_a : hosts) {
        HistoryTest test;
        test.load("/a"sv, host_of_a);
        test.load("/b"sv);
        test.hold("/a");
        test.press_and_wait_for_request(-1, "/a"sv);
        bool closed = false;
        test.view().on_close = [&] { closed = true; };
        test.traversable().definitely_close_top_level_traversable(false);
        // The server hasn't answered for /a.
        test.wait_for("the tab to close"sv, [&] { return closed; });
    }
}

TEST_CASE(process_of_a_loaded_frame_dies_before_the_frame_switches)
{
    // The other frame's page is still unloading for a navigation, and the traversal can't switch the first frame until it
    // has.
    HistoryTest test;
    test.serve("/page", "<iframe></iframe><iframe src=/g1></iframe>");
    test.serve("/g1", "<script>addEventListener('pagehide', () => { const request = new XMLHttpRequest(); request.open('GET', '/unloading', false); request.send(); })</script>");
    test.load("/page"sv);
    test.load_in_frame(0, test.url("/f1"sv, "localhost"sv).serialize().to_byte_string());
    test.load_in_frame(0, test.url("/f2"sv).serialize().to_byte_string());
    auto const& history = test.traversable().session_history();
    NonnullRefPtr document_state = history.get_the_target_history_entry(*test.traversable().children()[0], history.current_step() - 1)->document_state;
    test.hold("/f1");
    test.hold("/unloading");
    test.press_and_wait_for_request(-1, "/f1"sv);
    test.run("frame(1).location.href = '/g2'"sv);
    test.wait_for_request("/unloading"sv, 0);
    test.release("/f1"sv);
    test.wait_for("the frame's document"sv, [&] { return document_state->populated_document && document_state->populated_document->host(); });
    MUST(Core::System::kill(document_state->populated_document->host()->client().pid(), SIGKILL));
    test.wait_for("the frame's document to be gone"sv, [&] { return !document_state->populated_document; });
    test.release("/unloading"sv);
    test.settle();
    EXPECT_EQ(test.displayed(), "/page /f2 /g2"sv);
    EXPECT(!test.view().is_loading());
}

// The page is /b, which a traversal went back to, and its second frame is still loading. The tab went from /a to /b, whose
// frames then went from /f1 to /f2 and from /g1 to /g2, and to /c.
static void go_back_to_a_page_with_a_slow_frame(HistoryTest& test, StringView host_of_frame = "127.0.0.1"sv)
{
    test.serve("/b", "<iframe src=/f1></iframe><iframe src=/g1></iframe>");
    test.load("/a"sv);
    test.load("/b"sv);
    test.load_in_frame(0, "/f2"sv);
    test.load_in_frame(1, test.url("/g2"sv, host_of_frame).serialize().to_byte_string());
    test.load("/c"sv);
    test.hold("/g2");
    test.press_and_wait_for_request(-1, "/g2"sv);
    // The other frame doesn't wait for this one.
    // A navigation of it before it has loaded would be a replacement.
    test.wait_for("the other frame"sv, [&] { return test.displayed().starts_with("/b /f2 "sv) && test.traversable().children()[0]->active_document().is_completely_loaded(); });
}

TEST_CASE(restored_frames_load_at_the_same_time)
{
    for (auto host_of_frame : hosts) {
        HistoryTest test;
        test.serve("/b", "<iframe src=/f1></iframe><iframe src=/g1></iframe>");
        test.load("/b"sv);
        test.load_in_frame(0, "/f2"sv);
        test.load_in_frame(1, test.url("/g2"sv, host_of_frame).serialize().to_byte_string());
        test.load("/c"sv);
        test.hold("/f2");
        test.hold("/g2");
        auto requests_for_f2 = test.requests_for("/f2"sv);
        auto requests_for_g2 = test.requests_for("/g2"sv);
        test.press(-1);
        // The server hasn't answered for either.
        test.wait_for("both requests"sv, [&] { return test.requests_for("/f2"sv) > requests_for_f2 && test.requests_for("/g2"sv) > requests_for_g2; });
        test.release();
        test.settle();
        // The page can't read a frame of the other host.
        EXPECT_EQ(test.traversable().children()[1]->active_session_history_entry()->url.serialize_path(), "/g2"sv);
        EXPECT_EQ(test.controls(), "/b 3/4 back forward"sv);
        EXPECT_EQ(test.requests_for("/f2"sv), requests_for_f2 + 1);
        EXPECT_EQ(test.requests_for("/g2"sv), requests_for_g2 + 1);
    }
}

TEST_CASE(traversal_to_another_page_while_a_restored_frame_is_slow)
{
    struct Press {
        int delta;
        StringView path;
        StringView controls;
    };
    for (auto [delta, path, controls] : { Press { -3, "/a"sv, "/a 1/5 forward"sv }, Press { 1, "/c"sv, "/c 5/5 back"sv } }) {
        HistoryTest test;
        go_back_to_a_page_with_a_slow_frame(test);
        test.press(delta);
        // The server hasn't answered for /g2.
        test.settle();
        EXPECT_EQ(test.displayed(), path);
        EXPECT_EQ(test.controls(), controls);
        test.release();
        test.settle();
        EXPECT_EQ(test.displayed(), path);
    }
}

TEST_CASE(back_in_the_slow_restored_frame)
{
    for (auto host_of_frame : hosts) {
        HistoryTest test;
        go_back_to_a_page_with_a_slow_frame(test, host_of_frame);
        test.press(-1);
        // The server hasn't answered for /g2.
        test.settle();
        EXPECT_EQ(test.displayed(), "/b /f2 /g1"sv);
        EXPECT_EQ(test.controls(), "/b 3/5 back forward"sv);
        test.release();
        test.settle();
        EXPECT_EQ(test.displayed(), "/b /f2 /g1"sv);
        test.traverse(1);
        // The page can't read a frame of the other host.
        EXPECT_EQ(test.traversable().children()[1]->active_session_history_entry()->url.serialize_path(), "/g2"sv);
    }
}

TEST_CASE(back_in_another_frame_than_the_slow_restored_one)
{
    // The slow frame has the same entry at the step that the press goes to, so it goes on loading that.
    HistoryTest test;
    test.serve("/b", "<iframe src=/f1></iframe><iframe src=/g1></iframe>");
    test.load("/b"sv);
    test.load_in_frame(1, "/g2"sv);
    test.load_in_frame(0, "/f2"sv);
    test.load("/c"sv);
    test.hold("/g2");
    auto requests = test.requests_for("/g2"sv);
    test.press_and_wait_for_request(-1, "/g2"sv);
    test.wait_for("the other frame"sv, [&] { return test.displayed().starts_with("/b /f2 "sv); });
    test.press(-1);
    // The server hasn't answered for /g2.
    test.wait_for("the press"sv, [&] { return test.displayed().starts_with("/b /f1 "sv); });
    EXPECT_EQ(test.controls(), "/b 2/4 back forward"sv);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/b /f1 /g2"sv);
    EXPECT_EQ(test.requests_for("/g2"sv), requests + 1);
    EXPECT(test.displays_current_step());
}

TEST_CASE(reload_while_a_restored_frame_is_slow)
{
    HistoryTest test;
    go_back_to_a_page_with_a_slow_frame(test);
    auto requests = test.requests_for("/b"sv);
    test.view().reload();
    // The server hasn't answered for /g2. The reload starts the frames over.
    test.wait_for_request("/b"sv, requests);
    test.wait_for("the page"sv, [&] { return test.displayed() == "/b /f1 /g1"sv; });
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/b /f1 /g1"sv);
}

TEST_CASE(new_address_while_a_restored_frame_is_slow)
{
    HistoryTest test;
    go_back_to_a_page_with_a_slow_frame(test);
    test.view().load_from_browser_ui(test.url("/d"sv));
    // The server hasn't answered for /g2.
    test.wait_for("the page"sv, [&] { return test.displayed() == "/d"sv; });
    test.settle();
    EXPECT_EQ(test.controls(), "/d 5/5 back"sv);
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/d"sv);
}

TEST_CASE(navigation_of_another_frame_while_a_restored_frame_is_slow)
{
    HistoryTest test;
    go_back_to_a_page_with_a_slow_frame(test);
    test.run("frame(0).location.href = '/f3'"sv);
    // The server hasn't answered for /g2.
    test.wait_for("the navigation"sv, [&] { return test.displayed().starts_with("/b /f3 "sv); });
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/b /f3 /g2"sv);
    EXPECT_EQ(test.controls(), "/b 5/5 back"sv);
}

TEST_CASE(removal_of_a_slow_restored_frame)
{
    for (auto host_of_frame : hosts) {
        HistoryTest test;
        go_back_to_a_page_with_a_slow_frame(test, host_of_frame);
        test.run("document.querySelectorAll('iframe')[1].remove()"sv);
        // The server hasn't answered for /g2.
        test.settle();
        EXPECT_EQ(test.displayed(), "/b /f2"sv);
    }
}

TEST_CASE(stop_while_a_restored_frame_is_slow)
{
    // Today: the frame goes on loading.
    HistoryTest test;
    go_back_to_a_page_with_a_slow_frame(test);
    test.view().stop_loading();
    test.release();
    test.settle();
    EXPECT_EQ(test.displayed(), "/b /f2 /g2"sv);
    EXPECT_EQ(test.controls(), "/b 4/5 back forward"sv);
    test.traverse(-1);
    EXPECT_EQ(test.displayed(), "/b /f2 /g1"sv);
}

TEST_CASE(close_while_a_restored_frame_is_slow)
{
    HistoryTest test;
    go_back_to_a_page_with_a_slow_frame(test);
    bool closed = false;
    test.view().on_close = [&] { closed = true; };
    test.traversable().definitely_close_top_level_traversable(false);
    // The server hasn't answered for /g2.
    test.wait_for("the tab to close"sv, [&] { return closed; });
}
