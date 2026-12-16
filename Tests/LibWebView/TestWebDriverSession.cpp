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
#include <LibCore/TCPServer.h>
#include <LibCore/Timer.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGfx/SystemTheme.h>
#include <LibIPC/Transport.h>
#include <LibTest/TestCase.h>
#include <LibWebView/Extension.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>
#include <WebDriver/Client.h>
#include <WebDriver/Session.h>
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
        if (browser_pid > 0) {
            (void)kill(browser_pid, SIGKILL);
            (void)waitpid(browser_pid, nullptr, 0);
        }
        browser_transport = nullptr;
        Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
    }

    ErrorOr<NonnullRefPtr<WebDriver::Session::NewSessionPromise>> start(bool connect_browser = false)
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
        auto client = TRY(WebDriver::Client::try_create(move(buffered_socket), [this, connect_browser](auto const& endpoint, bool, auto const&) -> ErrorOr<Core::Process> {
            Array arguments { "60"sv };
            auto process = TRY(Core::Process::spawn("/bin/sleep"sv, arguments));
            browser_pid = process.pid();
            browser_endpoint = endpoint;
            if (connect_browser) {
#if defined(AK_OS_MACOS)
                auto ports = TRY(IPC::bootstrap_transport_from_mach_server(endpoint));
                browser_transport = TRY(IPC::Transport::create(move(ports.receive_right), move(ports.send_right)));
#else
                browser_transport = TRY(IPC::Transport::from_socket(TRY(Core::LocalSocket::connect(endpoint))));
#endif
            }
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

    bool browser_exited()
    {
        auto deadline = MonotonicTime::now() + AK::Duration::from_seconds(5);
        while (MonotonicTime::now() < deadline) {
            int status = 0;
            if (waitpid(browser_pid, &status, WNOHANG) == browser_pid) {
                browser_pid = -1;
                return WIFSIGNALED(status) && WTERMSIG(status) == SIGTERM;
            }
            usleep(1000);
        }
        return false;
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
    EXPECT(test.browser_exited());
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
    EXPECT(!test.weak_client);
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
