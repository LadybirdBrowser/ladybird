/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/Array.h>
#include <AK/IPv4Address.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/LexicalPath.h>
#include <AK/Time.h>
#include <LibCore/Directory.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Process.h>
#include <LibCore/Socket.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibCore/TCPServer.h>
#include <LibCore/Timer.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGfx/SystemTheme.h>
#include <LibIPC/Encoder.h>
#include <LibIPC/Message.h>
#include <LibIPC/Transport.h>
#include <LibTest/TestCase.h>
#include <LibWebView/Extension.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>
#include <WebDriver/Client.h>
#include <WebDriver/Session.h>
#include <WebDriver/WebDriverBrowserServerEndpoint.h>
#include <errno.h>
#include <signal.h>
#include <sys/wait.h>
#include <unistd.h>

#if defined(AK_OS_MACOS)
#    include <LibIPC/TransportBootstrapMach.h>
#endif

struct SessionTest {
    ~SessionTest()
    {
        WebDriver::Session::close_all();
        if (browser_pid > 0 && waitpid(browser_pid, nullptr, WNOHANG) == 0) {
            (void)kill(browser_pid, SIGKILL);
            (void)waitpid(browser_pid, nullptr, 0);
        }
        browser_transport = nullptr;
        Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
    }

    ErrorOr<NonnullRefPtr<WebDriver::Session::NewSessionPromise>> start(bool connect_browser = false, Optional<int> exit_status = {})
    {
#if !defined(AK_OS_MACOS)
        auto socket_directory = ByteString::formatted("{}/webdriver", TRY(Core::StandardPaths::runtime_directory()));
        TRY(Core::Directory::create(socket_directory, Core::Directory::CreateDirectories::Yes));
#endif
        auto server = TRY(Core::TCPServer::try_create());
        TRY(server->listen(IPv4Address(127, 0, 0, 1), 0));
        TRY(server->set_blocking(true));
        peer = TRY(Core::TCPSocket::connect("127.0.0.1", server->local_port().value()));
        auto socket = TRY(server->accept());
        auto buffered_socket = TRY(Core::BufferedTCPSocket::create(move(socket)));
        auto client = TRY(WebDriver::Client::try_create(move(buffered_socket), [this, connect_browser, exit_status](auto const& endpoint, bool, auto const&) -> ErrorOr<Core::Process> {
            browser_endpoint = endpoint;
            if (connect_browser) {
#if defined(AK_OS_MACOS)
                auto ports = TRY(IPC::bootstrap_transport_from_mach_server(endpoint));
                browser_transport = TRY(IPC::Transport::create(move(ports.receive_right), move(ports.send_right)));
#else
                browser_transport = TRY(IPC::Transport::from_socket(TRY(Core::LocalSocket::connect(endpoint))));
#endif
            }
            auto command = ByteString::formatted("exit {}", exit_status.value_or(0));
            Array shell_arguments { "-c"sv, command.view() };
            Array sleep_arguments { "60"sv };
            auto process = TRY(exit_status.has_value() ? Core::Process::spawn("/bin/sh"sv, shell_arguments) : Core::Process::spawn("/bin/sleep"sv, sleep_arguments));
            browser_pid = process.pid();
            return process;
        }));
        weak_client = client->make_weak_ptr<WebDriver::Client>();
        return WebDriver::Session::create(client, JsonObject {}, Web::WebDriver::SessionFlags::Http);
    }

    bool wait_until(Function<bool()> condition)
    {
        bool timed_out = false;
        auto timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(5), [&] { timed_out = true; });
        timer->start();
        Core::EventLoop::current().spin_until([&] { return condition() || timed_out; });
        timer->stop();
        return condition();
    }

    ErrorOr<NonnullRefPtr<WebDriver::Session>> start_active(Optional<int> exit_status = {})
    {
        auto promise = TRY(start(true, exit_status));
        auto message = TRY(Messages::WebDriverBrowserServer::DidCreateWindow::static_encode("window"_string));
        TRY(message.transfer_message(*browser_transport));
        if (!wait_until([&] { return promise->is_resolved() || promise->is_rejected(); }) || promise->is_rejected())
            return Error::from_string_literal("Browser session did not start");
        return promise->await().release_value().session;
    }

    ErrorOr<String> wait_for_connection_error(WebDriver::Session::WebDriverPromise& command)
    {
        if (!wait_until([&] { return command.is_rejected(); }))
            return Error::from_string_literal("Browser command was not rejected");
        auto response = command.await();
        EXPECT_EQ(response.error().error, "unknown error"sv);
        return response.error().message;
    }

    bool browser_running() const
    {
        siginfo_t info {};
        if (waitid(P_PID, browser_pid, &info, WEXITED | WNOHANG | WNOWAIT) != 0)
            return false;
        // macOS reports a stopped process even without WSTOPPED.
        return info.si_pid == 0 || info.si_code == CLD_STOPPED;
    }

    bool browser_ended()
    {
        return wait_until([&] { return !browser_running(); });
    }

    bool browser_reaped() const
    {
        siginfo_t info {};
        return waitid(P_PID, browser_pid, &info, WEXITED | WNOHANG | WNOWAIT) < 0 && errno == ECHILD;
    }

    OwnPtr<Core::TCPSocket> peer;
    ByteString browser_endpoint;
    OwnPtr<IPC::Transport> browser_transport;
    WeakPtr<WebDriver::Client> weak_client;
    pid_t browser_pid { -1 };
};

TEST_CASE(shutdown_closes_a_session_whose_browser_has_not_connected)
{
    Core::EventLoop event_loop;
    SessionTest test;
    RefPtr promise = TRY_OR_FAIL(test.start());
    bool rejected = false;
    promise->when_rejected([&](auto& error) {
        EXPECT_EQ(error.error, "session not created"sv);
        rejected = true;
    });
    promise = nullptr;

    EXPECT(WebDriver::Session::has_pending_http_session_creation());
    WebDriver::Session::close_all();
    EXPECT(rejected);
    EXPECT(!WebDriver::Session::has_pending_http_session_creation());
    EXPECT(!test.weak_client);
    EXPECT(test.browser_ended());
}

TEST_CASE(browser_connection_loss_during_startup_releases_the_session)
{
    Core::EventLoop event_loop;
    SessionTest test;
    RefPtr promise = TRY_OR_FAIL(test.start(true));
    bool rejected = false;
    promise->when_rejected([&](auto& error) {
        EXPECT_EQ(error.error, "session not created"sv);
        EXPECT(error.message.contains("Browser connection lost"sv));
        rejected = true;
    });
    promise = nullptr;
    test.browser_transport = nullptr;

    EXPECT(test.wait_until([&] { return rejected; }));
    EXPECT(!WebDriver::Session::has_pending_http_session_creation());
    EXPECT(test.wait_until([&] { return test.browser_reaped(); }));
    EXPECT(test.wait_until([&] { return !test.weak_client; }));
}

static void check_browser_exit(Optional<int> status, int signal, StringView expected_message)
{
    Core::EventLoop event_loop;
    SessionTest test;
    auto session = TRY_OR_FAIL(test.start_active(status));
    auto command = session->session_history();
    if (signal)
        TRY_OR_FAIL(Core::System::kill(test.browser_pid, signal));
    EXPECT(test.browser_ended());
    test.browser_transport = nullptr;

    auto message = TRY_OR_FAIL(test.wait_for_connection_error(*command));
    EXPECT_EQ(message, expected_message);
    EXPECT(test.browser_reaped());
}

TEST_CASE(browser_connection_loss_reports_exit_status)
{
    check_browser_exit(42, 0, "Browser connection lost: browser exited with status 42"sv);
}

TEST_CASE(browser_connection_loss_distinguishes_exit_143_from_sigterm)
{
    check_browser_exit(143, 0, "Browser connection lost: browser exited with status 143"sv);
    check_browser_exit({}, SIGTERM, "Browser connection lost: browser was killed by signal 15 (SIGTERM)"sv);
}

TEST_CASE(browser_connection_loss_while_still_running_does_not_delay_other_sessions)
{
    Core::EventLoop event_loop;
    SessionTest first;
    SessionTest second;
    auto session = TRY_OR_FAIL(first.start_active());
    auto other = TRY_OR_FAIL(second.start_active());
    auto command = session->session_history();
    // A stopped process outlives the driver's request to quit.
    TRY_OR_FAIL(Core::System::kill(first.browser_pid, SIGSTOP));
    first.browser_transport = nullptr;
    auto message = TRY_OR_FAIL(first.wait_for_connection_error(*command));
    EXPECT_EQ(message, "Browser connection lost"sv);
    EXPECT(!session->is_active());

    auto request = other->enqueue_http_request([] { return WebDriver::Session::WebDriverPromise::resolved(JsonValue {}); });
    EXPECT(second.wait_until([&] { return request->is_resolved() || request->is_rejected(); }));
    EXPECT(request->is_resolved());
    EXPECT(first.browser_running());
    TRY_OR_FAIL(Core::System::kill(first.browser_pid, SIGCONT));
    EXPECT(first.wait_until([&] { return first.browser_reaped(); }));
    auto final_message = TRY_OR_FAIL(first.wait_for_connection_error(*session->session_history()));
    EXPECT_EQ(final_message, "Browser connection lost: browser was killed by signal 15 (SIGTERM) after the driver asked it to quit"sv);
    EXPECT(other->is_active());
    EXPECT(second.browser_running());
}

TEST_CASE(browser_ending_after_connection_loss_is_reaped)
{
    Core::EventLoop event_loop;
    SessionTest test;
    auto session = TRY_OR_FAIL(test.start_active());
    TRY_OR_FAIL(Core::System::kill(test.browser_pid, SIGSTOP));
    test.browser_transport = nullptr;
    EXPECT(test.wait_until([&] { return !session->is_active(); }));
    TRY_OR_FAIL(Core::System::kill(test.browser_pid, SIGKILL));
    EXPECT(test.wait_until([&] { return test.browser_reaped(); }));
    auto message = TRY_OR_FAIL(test.wait_for_connection_error(*session->session_history()));
    EXPECT(message.starts_with_bytes("Browser connection lost: browser was killed by signal 9 (SIGKILL)"sv));
}

TEST_CASE(a_command_that_the_browser_drops_does_not_report_connection_loss)
{
    Core::EventLoop event_loop;
    SessionTest test;
    auto session = TRY_OR_FAIL(test.start_active());
    auto command = session->session_history();

    Optional<IPC::MessageHeader> request;
    EXPECT(test.wait_until([&] {
        (void)test.browser_transport->read_as_many_messages_as_possible_without_blocking([&](auto&& message) {
            auto header = IPC::MessageHeader::read(message.bytes.bytes());
            if (header.has_value() && header->request_id != 0)
                request = header;
        });
        return request.has_value();
    }));
    IPC::MessageBuffer answer;
    IPC::Encoder encoder { answer };
    TRY_OR_FAIL(encoder.encode(IPC::MessageHeader { request->endpoint_magic, IPC::ABANDONED_REQUEST_MESSAGE_ID, request->request_id }));
    TRY_OR_FAIL(answer.transfer_message(*test.browser_transport));

    auto message = TRY_OR_FAIL(test.wait_for_connection_error(*command));
    EXPECT_EQ(message, "Browser dropped the command without answering it"sv);
    EXPECT(session->is_active());
    EXPECT(test.browser_running());
}

TEST_CASE(closing_a_session_reaps_the_browser_without_reporting_connection_loss)
{
    Core::EventLoop event_loop;
    SessionTest test;
    auto session = TRY_OR_FAIL(test.start_active());
    session->close();
    EXPECT(test.wait_until([&] { return test.browser_reaped(); }));
    auto message = TRY_OR_FAIL(test.wait_for_connection_error(*session->session_history()));
    EXPECT_EQ(message, "Browser connection lost"sv);
}

TEST_CASE(driver_shutdown_ends_the_browser_without_reporting_connection_loss)
{
    Core::EventLoop event_loop;
    SessionTest test;
    auto session = TRY_OR_FAIL(test.start_active());
    auto command = session->session_history();
    WebDriver::Session::close_all();
    EXPECT(test.browser_ended());
    auto message = TRY_OR_FAIL(test.wait_for_connection_error(*command));
    EXPECT_EQ(message, "Browser connection lost"sv);
}

TEST_CASE(driver_shutdown_reports_how_a_browser_that_just_went_away_ended)
{
    Core::EventLoop event_loop;
    SessionTest test;
    auto session = TRY_OR_FAIL(test.start_active());
    TRY_OR_FAIL(Core::System::kill(test.browser_pid, SIGSTOP));
    test.browser_transport = nullptr;
    EXPECT(test.wait_until([&] { return !session->is_active(); }));
    TRY_OR_FAIL(Core::System::kill(test.browser_pid, SIGKILL));
    siginfo_t info {};
    EXPECT_EQ(waitid(P_PID, test.browser_pid, &info, WEXITED | WNOWAIT), 0);
    WebDriver::Session::close_all();
    EXPECT(test.browser_reaped());
    auto message = TRY_OR_FAIL(test.wait_for_connection_error(*session->session_history()));
    EXPECT(message.starts_with_bytes("Browser connection lost: browser was killed by signal 9 (SIGKILL)"sv));
}

TEST_CASE(driver_shutdown_ends_a_browser_that_just_lost_its_connection)
{
    Core::EventLoop event_loop;
    SessionTest test;
    auto session = TRY_OR_FAIL(test.start_active());
    test.browser_transport = nullptr;
    EXPECT(test.wait_until([&] { return !session->is_active(); }));
    WebDriver::Session::close_all();
    EXPECT(test.browser_ended());
}

TEST_CASE(bidi_navigation_to_an_identity_redirect_is_canceled_in_a_frame_and_in_its_tab)
{
    Test::HeadlessTestEnvironment environment { "TestWebDriverSession"sv };
    OwnPtr<Test::HeadlessApplication> app;
    SessionTest test;
    auto starting = TRY_OR_FAIL(test.start());
#if defined(AK_OS_MACOS)
    Array arguments { "--webdriver-browser-mach-server-name"sv, test.browser_endpoint.view() };
#else
    Array arguments { "--webdriver-browser-path"sv, test.browser_endpoint.view() };
#endif
    app = TRY_OR_FAIL(environment.create_application(arguments));
    auto directory = TRY_OR_FAIL(FileSystem::real_path("../LibWeb/Extensions/identity"sv));
    auto extension = TRY_OR_FAIL(app->load_extension(directory));
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });
    size_t loads = 0;
    view->on_load_finish = [&](auto const&) { ++loads; };
    Core::EventLoop::current().spin_until([&] { return loads == 1; });
    view->load_from_browser_ui(extension->options_url().value());
    Core::EventLoop::current().spin_until([&] { return loads == 2; });

    auto started = starting->await();
    VERIFY(!started.is_error());
    auto session = started.release_value().session;
    Test::PageServer provider { [](StringView path) {
        if (path == "/script"sv)
            return Test::PageResponse { .body = "<script>location.href = decodeURIComponent(location.hash.slice(1))</script>"sv };
        return Test::PageResponse { .body = R"(<iframe onload="document.title = 'ready'"></iframe>)"sv };
    } };
    auto url = provider.url("127.0.0.1"sv, "/sign-in"sv);
    view->run_javascript(MUST(String::formatted(R"js(
        document.title = browser.identity.getRedirectURL();
        browser.identity.launchWebAuthFlow({{ url: "{}", interactive: true }}).then(() => document.title = "done");
    )js",
        url)));

    String tab;
    Core::EventLoop::current().spin_until([&] {
        WebView::ViewImplementation::for_each_view([&](auto& candidate) {
            if (candidate.url() == url && candidate.title() == "ready"sv)
                tab = candidate.handle();
            return IterationDecision::Continue;
        });
        return !tab.is_empty() && view->title().to_utf8().starts_with_bytes("https://"sv);
    });
    JsonObject root;
    root.set("root"sv, tab);
    auto tree = session->perform_bidi_browser_command("browsingContext.getTree"sv, move(root))->await();
    VERIFY(!tree.is_error());
    auto const& context = tree.value().as_object().get_array("contexts"sv)->at(0).as_object();
    auto frame = context.get_array("children"sv)->at(0).as_object().get_string("context"sv).value();
    auto navigate = [&](String const& target) {
        JsonObject params;
        params.set("context"sv, target);
        params.set("url"sv, view->title().to_utf8());
        params.set("wait"sv, "complete"sv);
        auto command = session->perform_bidi_browser_command("browsingContext.navigate"sv, move(params));
        if (!test.wait_until([&] { return command->is_rejected() || command->is_resolved(); }))
            return false;
        auto result = command->await();
        return result.is_error() && result.error().error == "unknown error"sv && result.error().message == "Navigation was canceled"sv;
    };
    EXPECT(navigate(frame));
    EXPECT(navigate(tab));
    EXPECT(test.wait_until([&] { return view->title() == "done"sv; }));

    view->run_javascript(MUST(String::formatted(R"js(
        const callback = browser.identity.getRedirectURL("from-script");
        const url = "{}#" + encodeURIComponent(callback);
        browser.identity.launchWebAuthFlow({{ url, interactive: true }}).then(result => {{
            if (result === callback)
                document.title = "script redirect";
        }});
    )js",
        provider.url("127.0.0.1"sv, "/script"sv))));
    EXPECT(test.wait_until([&] { return view->title() == "script redirect"sv; }));
}
