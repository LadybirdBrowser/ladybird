/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/ByteString.h>
#include <AK/HashMap.h>
#include <AK/LexicalPath.h>
#include <AK/NonnullOwnPtr.h>
#include <LibCore/EventLoop.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/URL.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/ProcessManager.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WorkerAgentManager.h>

namespace {

// The page shows what the worker says in its title, over and over, so a test sees the worker's state at any time.
constexpr auto page = R"html(<!DOCTYPE html><script>
const parameters = new URLSearchParams(location.search);
const worker = new SharedWorker(parameters.get("script") ?? "/worker.js", {
    name: parameters.get("name"),
    extendedLifetime: parameters.has("extended"),
});
const pings = setInterval(() => worker.port.postMessage("ping"), 5);
let errors = 0;
worker.onerror = () => {
    ++errors;
    clearInterval(pings);
    document.title = "error";
};
worker.port.onmessage = event => {
    if (document.title !== "error")
        document.title = event.data;
};
document.title = "waiting";
</script>)html"sv;

constexpr auto worker_script = R"js(
const id = Math.random().toString(36).slice(2);
let owners = 0;
let pings = 0;
const lastPings = new Map();
onconnect = event => {
    ++owners;
    const port = event.ports[0];
    port.onmessage = () => {
        const now = performance.now();
        lastPings.set(port, now);
        const pingingOwners = [...lastPings.values()].filter(time => now - time < 100).length;
        port.postMessage(`${id} ${owners} ${++pings} ${pingingOwners}`);
    };
    port.start();
};
)js"sv;

constexpr auto cross_origin_isolation_headers = "Cross-Origin-Opener-Policy: same-origin\r\nCross-Origin-Embedder-Policy: require-corp\r\n"sv;

enum class HeldScript {
    BeforeHeaders,
    BeforeLastByte,
    Missing,
};

Test::PageResponse respond(StringView path, HeldScript held_script)
{
    auto is_script = path.starts_with("/worker"sv) || path.starts_with("/isolated-worker"sv);
    auto is_isolated = path.starts_with("/isolated"sv);
    auto is_held = path == "/worker-held.js"sv;
    return {
        .status = is_held && held_script == HeldScript::Missing ? "404 Not Found"sv : "200 OK"sv,
        .content_type = is_script ? "text/javascript"sv : "text/html"sv,
        .headers = is_isolated ? cross_origin_isolation_headers : ""sv,
        .body = is_script ? worker_script : page,
        .hold = is_held && held_script != HeldScript::BeforeLastByte,
        .hold_last_byte = is_held && held_script == HeldScript::BeforeLastByte,
    };
}

struct WorkerStatus {
    ByteString id;
    size_t owners { 0 };
    size_t pings { 0 };
    size_t pinging_owners { 0 };
};

class Browser {
public:
    using Tab = NonnullOwnPtr<WebView::HeadlessWebView>;

    Browser()
        : m_theme(MUST(Gfx::load_system_theme(LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv).string())))
    {
        auto& process_manager = WebView::Application::process_manager();
        process_manager.on_process_exited = [this, previous = move(process_manager.on_process_exited)](WebView::Process&& process, Optional<int> exit_status) {
            m_exit_statuses.set(process.pid(), exit_status);
            previous(move(process), exit_status);
        };
    }

    Test::PageServer& server() { return m_server; }

    void set_held_script(HeldScript response) { m_held_script = response; }

    Tab open(URL::URL const& url, WebView::IsPrivate is_private = WebView::IsPrivate::No)
    {
        auto tab = WebView::HeadlessWebView::create(m_theme, { 800, 600 }, is_private);
        tab->load_from_browser_ui(url);
        (void)worker_status_of(*tab);
        return tab;
    }

    Tab open_while_the_worker_script_is_held(URL::URL const& url)
    {
        auto tab = WebView::HeadlessWebView::create(m_theme, { 800, 600 }, WebView::IsPrivate::No);
        tab->load_from_browser_ui(url);
        Core::EventLoop::current().spin_until([&] { return m_server.holds_a_response() && tab->title() == "waiting"sv; });
        return tab;
    }

    void close(Tab tab)
    {
        bool closed = false;
        tab->on_close = [&] { closed = true; };
        tab->request_close();
        Core::EventLoop::current().spin_until([&] { return closed; });
    }

    WorkerStatus worker_status_of(WebView::HeadlessWebView const& tab)
    {
        Optional<WorkerStatus> status;
        Core::EventLoop::current().spin_until([&] {
            auto parts = tab.title().to_byte_string().split(' ');
            if (parts.size() != 4)
                return false;
            status = WorkerStatus { parts[0], parts[1].to_number<size_t>().value(), parts[2].to_number<size_t>().value(), parts[3].to_number<size_t>().value() };
            return true;
        });
        return status.release_value();
    }

    // The worker answers a tab after whatever happened to its process.
    void expect_worker_answers(WebView::HeadlessWebView const& tab)
    {
        auto pings = worker_status_of(tab).pings;
        Core::EventLoop::current().spin_until([&] { return worker_status_of(tab).pings > pings; });
    }

    void wait_for_exit(pid_t pid)
    {
        Core::EventLoop::current().spin_until([&] { return m_exit_statuses.contains(pid); });
    }

    void expect_clean_exit(pid_t pid)
    {
        wait_for_exit(pid);
        auto exit_status = m_exit_statuses.get(pid).value();
        EXPECT(exit_status.has_value() && WIFEXITED(*exit_status) && WEXITSTATUS(*exit_status) == 0);
    }

    void wait_for_no_workers()
    {
        Core::EventLoop::current().spin_until([] { return WebView::WorkerAgentManager::the().client_count() == 0; });
    }

    bool has_exited(pid_t pid) const { return m_exit_statuses.contains(pid); }

private:
    Core::AnonymousBuffer m_theme;
    HeldScript m_held_script { HeldScript::BeforeHeaders };
    Test::PageServer m_server { [this](StringView path) { return respond(path, m_held_script); } };
    HashMap<pid_t, Optional<int>> m_exit_statuses;
};

bool hosts_shared_worker(WebView::HeadlessWebView const& tab)
{
    return WebView::WorkerAgentManager::the().hosts_shared_worker(tab.page().client());
}

size_t worker_count()
{
    return WebView::WorkerAgentManager::the().client_count();
}

}

static void two_tabs_share_one_worker_that_outlives_the_tab_hosting_it(Browser& browser)
{
    auto url = browser.server().url("127.0.0.1"sv, "/page?name=shared"sv);
    auto host_tab = browser.open(url);
    auto other_tab = browser.open(url);
    auto host_pid = host_tab->web_content_pid();
    auto other_pid = other_tab->web_content_pid();

    EXPECT_NE(host_pid, other_pid);
    EXPECT_EQ(worker_count(), 1u);
    EXPECT(hosts_shared_worker(*host_tab));
    EXPECT(!hosts_shared_worker(*other_tab));
    auto host = host_tab->page().client().make_weak_ptr<WebView::WebContentClient>();
    EXPECT(host->isolation_key() == other_tab->page().client().isolation_key());
    auto decoder_site = host->site_for_image_decoder();
    EXPECT(decoder_site.has_value());
    EXPECT_EQ(browser.worker_status_of(*host_tab).id, browser.worker_status_of(*other_tab).id);
    EXPECT_EQ(browser.worker_status_of(*other_tab).owners, 2u);

    browser.close(move(host_tab));
    browser.expect_worker_answers(*other_tab);
    EXPECT(!browser.has_exited(host_pid));
    EXPECT_EQ(worker_count(), 1u);
    VERIFY(host);
    EXPECT(host->site_for_image_decoder() == decoder_site);

    // That took the last owner, and with it the only thing the host still had to do.
    browser.close(move(other_tab));
    browser.expect_clean_exit(host_pid);
    browser.expect_clean_exit(other_pid);
    EXPECT_EQ(worker_count(), 0u);
}

enum class AskToClose {
    No,
    Yes,
};

static void tab_hosting_the_worker_goes_without_waiting_for_its_process(Browser& browser, AskToClose ask_to_close)
{
    auto url = browser.server().url("127.0.0.1"sv, ask_to_close == AskToClose::Yes ? "/page?name=asked-close"sv : "/page?name=forced-close"sv);
    auto host_tab = browser.open(url);
    auto other_tab = browser.open(url);
    auto host_pid = host_tab->web_content_pid();
    auto other_pid = other_tab->web_content_pid();

    Core::EventLoop::current().spin_until([&] { return browser.worker_status_of(*other_tab).pinging_owners == 2; });

    // The process goes on for the worker, but the document that was in the tab must not go on with it.
    if (ask_to_close == AskToClose::Yes)
        host_tab->request_close();
    {
        auto closed_tab = move(host_tab);
    }
    Core::EventLoop::current().spin_until([&] { return browser.worker_status_of(*other_tab).pinging_owners == 1; });
    browser.expect_worker_answers(*other_tab);
    EXPECT(!browser.has_exited(host_pid));

    browser.close(move(other_tab));
    browser.expect_clean_exit(host_pid);
    browser.expect_clean_exit(other_pid);
}

static void owner_in_the_host_navigates_away(Browser& browser)
{
    auto url = browser.server().url("127.0.0.1"sv, "/page?name=navigation"sv);
    auto host_tab = browser.open(url);
    auto other_tab = browser.open(url);
    auto host_pid = host_tab->web_content_pid();

    auto id = browser.worker_status_of(*other_tab).id;
    host_tab->load_from_browser_ui(browser.server().url("localhost"sv, "/page?name=navigation"sv));
    Core::EventLoop::current().spin_until([&] { return host_tab->web_content_pid() != host_pid; });
    Core::EventLoop::current().spin_until([&] { return browser.worker_status_of(*host_tab).id != id; });

    browser.expect_worker_answers(*other_tab);
    EXPECT_EQ(browser.worker_status_of(*other_tab).id, id);
    EXPECT(!browser.has_exited(host_pid));

    browser.close(move(other_tab));
    browser.expect_clean_exit(host_pid);
    browser.close(move(host_tab));
    browser.wait_for_no_workers();
}

static void extended_lifetime_outlives_the_last_tab(Browser& browser)
{
    auto url = browser.server().url("127.0.0.1"sv, "/page?name=extended&extended"sv);
    auto first_tab = browser.open(url);
    auto host_pid = first_tab->web_content_pid();
    auto id = browser.worker_status_of(*first_tab).id;
    browser.close(move(first_tab));
    EXPECT_EQ(worker_count(), 1u);
    EXPECT(!browser.has_exited(host_pid));

    // A new owner in another process finds the worker where its last owner left it.
    auto second_tab = browser.open(url);
    EXPECT_NE(second_tab->web_content_pid(), host_pid);
    EXPECT_EQ(browser.worker_status_of(*second_tab).id, id);

    // NB: The last owner leaves with a short timeout, so the test sees the worker end without waiting for 30 seconds.
    auto timeout = AK::Duration::from_milliseconds(50);
    WebView::WorkerAgentManager::the().set_extended_lifetime_shared_worker_timeout_for_testing(timeout);
    auto start = MonotonicTime::now();
    browser.close(move(second_tab));
    browser.expect_clean_exit(host_pid);
    EXPECT((MonotonicTime::now() - start) >= timeout);
    EXPECT_EQ(worker_count(), 0u);
}

static void extended_lifetime_ends_with_the_private_session(Browser& browser)
{
    auto url = browser.server().url("127.0.0.1"sv, "/page?name=private-extended&extended"sv);
    auto tab = browser.open(url, WebView::IsPrivate::Yes);
    auto host_pid = tab->web_content_pid();
    browser.close(move(tab));
    EXPECT_EQ(worker_count(), 1u);

    WebView::Application::the().reset_private_browsing_session();
    browser.expect_clean_exit(host_pid);
    EXPECT_EQ(worker_count(), 0u);
}

static void crash_of_the_host_reaches_every_owner(Browser& browser)
{
    auto url = browser.server().url("127.0.0.1"sv, "/page?name=crash"sv);
    auto host_tab = browser.open(url);
    auto other_tab = browser.open(url);
    auto host_pid = host_tab->web_content_pid();

    host_tab->on_web_content_crashed = [](auto) { };
    host_tab->debug_request("crash-current-page"sv);
    Core::EventLoop::current().spin_until([&] { return other_tab->title() == "error"sv; });
    browser.wait_for_exit(host_pid);
    browser.wait_for_no_workers();

    browser.close(move(other_tab));
}

static void same_url_stays_apart_in_private_and_normal_sessions(Browser& browser)
{
    auto url = browser.server().url("127.0.0.1"sv, "/page?name=sessions"sv);
    auto normal_tab = browser.open(url);
    auto private_tab = browser.open(url, WebView::IsPrivate::Yes);

    EXPECT_NE(normal_tab->web_content_pid(), private_tab->web_content_pid());
    EXPECT_NE(browser.worker_status_of(*normal_tab).id, browser.worker_status_of(*private_tab).id);
    EXPECT_EQ(worker_count(), 2u);
    EXPECT(hosts_shared_worker(*normal_tab));
    EXPECT(hosts_shared_worker(*private_tab));

    browser.close(move(normal_tab));
    browser.close(move(private_tab));
    browser.wait_for_no_workers();
}

static void same_url_stays_apart_in_private_sessions_either_side_of_a_restart(Browser& browser)
{
    auto url = browser.server().url("127.0.0.1"sv, "/page?name=restart"sv);
    auto previous_tab = browser.open(url, WebView::IsPrivate::Yes);
    WebView::Application::the().reset_private_browsing_session();
    auto next_tab = browser.open(url, WebView::IsPrivate::Yes);

    EXPECT_NE(&previous_tab->page().client().session(), &next_tab->page().client().session());
    EXPECT_NE(browser.worker_status_of(*previous_tab).id, browser.worker_status_of(*next_tab).id);
    EXPECT_EQ(worker_count(), 2u);

    browser.close(move(previous_tab));
    browser.close(move(next_tab));
    browser.wait_for_no_workers();
}

static void broadcast_channels_stay_apart_in_private_sessions_either_side_of_a_restart(Browser& browser)
{
    auto url = browser.server().url("127.0.0.1"sv, "/page?name=broadcast"sv);
    auto previous_tab = browser.open(url, WebView::IsPrivate::Yes);
    WebView::Application::the().reset_private_browsing_session();
    auto listening_tab = browser.open(url, WebView::IsPrivate::Yes);
    auto posting_tab = browser.open(url, WebView::IsPrivate::Yes);

    auto run_and_wait_for_title = [](auto& tab, StringView script, StringView title) {
        tab->run_javascript(MUST(String::formatted("clearInterval(pings); worker.port.onmessage = null; window.channel = new BroadcastChannel('channel'); {}", script)));
        Core::EventLoop::current().spin_until([&] { return tab->title() == title; });
    };
    run_and_wait_for_title(listening_tab, "channel.onmessage = event => { channel.onmessage = null; document.title = `heard ${event.data}`; }; document.title = 'listening';"sv, "listening"sv);
    // The title follows the message to the browser process, so a leaked message is ahead of the next one.
    run_and_wait_for_title(previous_tab, "channel.postMessage('previous'); document.title = 'posted';"sv, "posted"sv);
    run_and_wait_for_title(posting_tab, "channel.postMessage('next'); document.title = 'posted';"sv, "posted"sv);
    Core::EventLoop::current().spin_until([&] { return listening_tab->title() != "listening"sv; });
    EXPECT_EQ(listening_tab->title(), "heard next"sv);

    browser.close(move(previous_tab));
    browser.close(move(listening_tab));
    browser.close(move(posting_tab));
    browser.wait_for_no_workers();
}

static void cross_site_frame_has_the_session_of_its_tab(Browser& browser)
{
    auto tab = browser.open(browser.server().url("127.0.0.1"sv, "/page?name=frame-parent"sv), WebView::IsPrivate::Yes);
    auto& session = tab->page().client().session();

    // The page adds the frame once the private session it belongs to has been restarted.
    WebView::Application::the().reset_private_browsing_session();
    auto frame_url = browser.server().url("localhost"sv, "/page?name=frame-child"sv);
    tab->run_javascript(MUST(String::formatted("document.body.appendChild(document.createElement('iframe')).src = '{}';", frame_url)));
    Core::EventLoop::current().spin_until([] { return worker_count() == 2; });

    size_t host_count = 0;
    WebView::WebContentClient::for_each_client([&](WebView::WebContentClient& client) {
        if (WebView::WorkerAgentManager::the().hosts_shared_worker(client)) {
            EXPECT_EQ(&client.session(), &session);
            ++host_count;
        }
        return IterationDecision::Continue;
    });
    EXPECT_EQ(host_count, 2u);

    browser.close(move(tab));
    browser.wait_for_no_workers();
}

static void cross_site_pages_never_share_a_process(Browser& browser)
{
    auto first_tab = browser.open(browser.server().url("127.0.0.1"sv, "/page?name=sites"sv));
    auto second_tab = browser.open(browser.server().url("localhost"sv, "/page?name=sites"sv));

    EXPECT_NE(first_tab->web_content_pid(), second_tab->web_content_pid());
    EXPECT_NE(browser.worker_status_of(*first_tab).id, browser.worker_status_of(*second_tab).id);
    EXPECT(hosts_shared_worker(*first_tab));
    EXPECT(hosts_shared_worker(*second_tab));

    browser.close(move(first_tab));
    browser.close(move(second_tab));
    browser.wait_for_no_workers();
}

static void cross_origin_isolated_owner_gets_a_process_without_a_page_for_its_worker(Browser& browser)
{
    auto url = browser.server().url("127.0.0.1"sv, "/isolated-page?name=isolated&script=/isolated-worker.js"sv);
    auto tab = browser.open(url);
    EXPECT_EQ(worker_count(), 1u);
    EXPECT(!hosts_shared_worker(*tab));

    Optional<pid_t> host_pid;
    WebView::WebContentClient::for_each_client([&](WebView::WebContentClient& client) {
        if (WebView::WorkerAgentManager::the().hosts_shared_worker(client)) {
            host_pid = client.pid();
            auto const& document = tab->traversable().active_document();
            EXPECT(client.isolation_key() == WebView::IsolationKey { url.origin() });
            VERIFY(document.isolation_key().has_value());
            EXPECT(document.isolation_key()->is_cross_origin_isolated);
            EXPECT(client.isolation_key() != document.isolation_key());
            EXPECT(!client.can_reuse_for(document));
            EXPECT(!client.can_reuse_for_first_document_of_tab(document));
            VERIFY(client.site_for_image_decoder().has_value());
            EXPECT(client.site_for_image_decoder() == tab->page().client().site_for_image_decoder());
        }
        return IterationDecision::Continue;
    });
    EXPECT(host_pid.has_value());
    EXPECT_NE(*host_pid, tab->web_content_pid());

    browser.close(move(tab));
    browser.expect_clean_exit(*host_pid);
}

static void process_without_a_page_for_a_worker_has_the_session_of_its_owner(Browser& browser)
{
    auto tab = browser.open(browser.server().url("127.0.0.1"sv, "/isolated-page?name=isolated-private&script=/isolated-worker.js"sv), WebView::IsPrivate::Yes);
    auto& session = tab->page().client().session();

    // The page starts another worker once the private session it belongs to has been restarted.
    WebView::Application::the().reset_private_browsing_session();
    tab->run_javascript("window.laterWorker = new SharedWorker('/isolated-worker.js', { name: 'isolated-private-later' });"_string);
    Core::EventLoop::current().spin_until([] { return worker_count() == 2; });

    size_t host_count = 0;
    WebView::WebContentClient::for_each_client([&](WebView::WebContentClient& client) {
        if (WebView::WorkerAgentManager::the().hosts_shared_worker(client)) {
            EXPECT_EQ(&client.session(), &session);
            ++host_count;
        }
        return IterationDecision::Continue;
    });
    EXPECT_EQ(host_count, 2u);

    browser.close(move(tab));
    browser.wait_for_no_workers();
}

static void last_owner_leaves_while_the_script_is_fetched(Browser& browser, HeldScript hold)
{
    browser.set_held_script(hold);
    auto tab = browser.open(browser.server().url("127.0.0.1"sv, "/page?name=stays"sv));
    auto pid = tab->web_content_pid();
    tab->run_javascript(R"js(
        const frame = document.createElement("iframe");
        frame.src = "/page?name=leaves&script=/worker-held.js";
        document.body.append(frame);
    )js"_string);
    Core::EventLoop::current().spin_until([&] { return browser.server().holds_a_response(); });
    EXPECT_EQ(worker_count(), 2u);
    browser.set_held_script(HeldScript::BeforeHeaders);
    browser.expect_worker_answers(*tab);

    tab->run_javascript("frame.remove();"_string);
    Core::EventLoop::current().spin_until([] { return worker_count() == 1; });
    Core::EventLoop::current().spin_until([&] { return browser.server().held_requests_were_cancelled(); });

    browser.expect_worker_answers(*tab);
    EXPECT_EQ(tab->web_content_pid(), pid);

    browser.close(move(tab));
    browser.expect_clean_exit(pid);
}

static void owner_connects_while_the_script_is_fetched(Browser& browser)
{
    auto url = browser.server().url("127.0.0.1"sv, "/page?name=held&script=/worker-held.js"sv);
    auto first_tab = browser.open_while_the_worker_script_is_held(url);
    auto second_tab = browser.open_while_the_worker_script_is_held(url);
    EXPECT_EQ(worker_count(), 1u);

    browser.server().send_held_responses();
    EXPECT_EQ(browser.worker_status_of(*first_tab).id, browser.worker_status_of(*second_tab).id);
    Core::EventLoop::current().spin_until([&] { return browser.worker_status_of(*first_tab).owners == 2; });

    browser.close(move(first_tab));
    browser.close(move(second_tab));
    browser.wait_for_no_workers();
}

static void script_fails_to_load_with_two_owners(Browser& browser, HeldScript failure)
{
    auto url = browser.server().url("127.0.0.1"sv, "/page?name=missing&script=/worker-held.js"sv);
    browser.set_held_script(failure);
    auto first_tab = browser.open_while_the_worker_script_is_held(url);
    auto second_tab = browser.open_while_the_worker_script_is_held(url);
    EXPECT_EQ(worker_count(), 1u);

    browser.set_held_script(HeldScript::BeforeHeaders);
    if (failure == HeldScript::BeforeLastByte) {
        // The script is valid without its last newline, but a failed read must never run it.
        browser.server().drop_held_responses();
    } else {
        browser.server().send_held_responses();
    }
    Core::EventLoop::current().spin_until([&] { return first_tab->title() == "error"sv && second_tab->title() == "error"sv; });

    // The same constructor call starts another worker.
    first_tab->run_javascript(R"js(
        const nextWorker = new SharedWorker("/worker-held.js", { name: "missing" });
        nextWorker.onerror = () => { document.title = "the next worker failed"; };
        nextWorker.port.onmessage = () => { document.title = `the next worker answers after ${errors} error`; };
        nextWorker.port.postMessage("ping");
    )js"_string);
    Core::EventLoop::current().spin_until([&] { return browser.server().holds_a_response(); });
    browser.server().send_held_responses();
    Core::EventLoop::current().spin_until([&] { return first_tab->title() != "error"sv; });
    EXPECT_EQ(first_tab->title(), "the next worker answers after 1 error"sv);

    second_tab->run_javascript("document.title = `${errors} error`;"_string);
    Core::EventLoop::current().spin_until([&] { return second_tab->title() != "error"sv; });
    EXPECT_EQ(second_tab->title(), "1 error"sv);

    browser.close(move(first_tab));
    browser.close(move(second_tab));
    browser.wait_for_no_workers();
}

TEST_CASE(shared_worker_host)
{
    Test::HeadlessTestEnvironment environment { "TestSharedWorkerHost"sv, 120 };
    auto app = TRY_OR_FAIL(environment.create_application());
    Browser browser;

    two_tabs_share_one_worker_that_outlives_the_tab_hosting_it(browser);
    tab_hosting_the_worker_goes_without_waiting_for_its_process(browser, AskToClose::No);
    tab_hosting_the_worker_goes_without_waiting_for_its_process(browser, AskToClose::Yes);
    owner_in_the_host_navigates_away(browser);
    crash_of_the_host_reaches_every_owner(browser);
    same_url_stays_apart_in_private_and_normal_sessions(browser);
    same_url_stays_apart_in_private_sessions_either_side_of_a_restart(browser);
    broadcast_channels_stay_apart_in_private_sessions_either_side_of_a_restart(browser);
    cross_site_frame_has_the_session_of_its_tab(browser);
    cross_site_pages_never_share_a_process(browser);
    last_owner_leaves_while_the_script_is_fetched(browser, HeldScript::BeforeHeaders);
    last_owner_leaves_while_the_script_is_fetched(browser, HeldScript::BeforeLastByte);
    owner_connects_while_the_script_is_fetched(browser);
    script_fails_to_load_with_two_owners(browser, HeldScript::Missing);
    script_fails_to_load_with_two_owners(browser, HeldScript::BeforeLastByte);
    cross_origin_isolated_owner_gets_a_process_without_a_page_for_its_worker(browser);
    process_without_a_page_for_a_worker_has_the_session_of_its_owner(browser);
    extended_lifetime_ends_with_the_private_session(browser);
    extended_lifetime_outlives_the_last_tab(browser);
}
