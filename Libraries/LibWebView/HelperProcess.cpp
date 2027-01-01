/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Enumerate.h>
#include <AK/HashMap.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/LexicalPath.h>
#include <AK/NeverDestroyed.h>
#include <AK/ScopeGuard.h>
#include <AK/StringBuilder.h>
#include <AudioServer/SandboxPolicy.h>
#include <CameraServer/SandboxPolicy.h>
#include <Compositor/SandboxPolicy.h>
#include <ImageDecoder/SandboxPolicy.h>
#include <LibCore/ElapsedTimer.h>
#include <LibCore/File.h>
#include <LibCore/Process.h>
#include <LibCore/System.h>
#include <LibGfx/Font/FontService.h>
#include <LibSandbox/ConnectBroker.h>
#include <LibSandbox/Sandbox.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/AudioServerControlClient.h>
#include <LibWebView/CameraDaemonSocket.h>
#include <LibWebView/CameraServerControlClient.h>
#include <LibWebView/CompositorClient.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionWebRequests.h>
#include <LibWebView/HelperProcess.h>
#include <LibWebView/ImageDecoderControlClient.h>
#include <LibWebView/RecentLossCounter.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/ScreenCaptureServerControlClient.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/VideoDecoderServerControlClient.h>
#include <MediaServer/SandboxPolicy.h>
#include <RequestServer/SandboxPolicy.h>
#include <ScreenCaptureServer/SandboxPolicy.h>
#include <Services/RendererSandboxPolicy.h>
#include <VideoDecoderServer/SandboxPolicy.h>
#include <WebRTCClient/SandboxPolicy.h>

#if defined(AK_OS_MACOS)
#    include <notify.h>
#    include <signal.h>
#    include <sys/wait.h>
#elif defined(AK_OS_LINUX)
#    include <AudioServer/BrokeredAudioDaemon.h>
#    include <CameraServer/BrokeredCameraDaemon.h>
#    include <LibWebView/AudioDaemonSocket.h>
#    include <signal.h>
#    include <sys/socket.h>
#    include <sys/wait.h>
#endif

namespace WebView {

struct CPUProfiler {
    Core::Process process;
    OwnPtr<Core::File> control_socket;
};

static ErrorOr<CPUProfiler> launch_cpu_profiler(StringView server_name, pid_t pid, Optional<ByteString> const& configured_output)
{
#if defined(AK_OS_MACOS)
    auto output = configured_output.value_or(ByteString::formatted("Ladybird-{}-{}.trace", server_name, pid));
    auto notification_name = ByteString::formatted("org.ladybird.cpu-profiler-ready.{}.{}", Core::System::getpid(), pid);

    int notification_token = 0;
    if (notify_register_check(notification_name.characters(), &notification_token) != NOTIFY_STATUS_OK)
        return Error::from_string_literal("Unable to register for the xctrace startup notification");
    ScopeGuard cancel_notification = [&] { notify_cancel(notification_token); };

    Vector<ByteString> arguments {
        "record"sv,
        "--template"sv,
        "Time Profiler"sv,
        "--attach"sv,
        ByteString::number(pid),
        "--output"sv,
        output,
        "--notify-tracing-started"sv,
        notification_name,
        "--no-prompt"sv,
    };
    auto profiler = TRY(Core::Process::spawn({
        .executable = "xctrace"sv,
        .search_for_executable_in_path = true,
        .arguments = arguments,
    }));
    ArmedScopeGuard stop_profiler = [&] {
        (void)Core::System::kill(profiler.pid(), SIGINT);
        (void)profiler.wait_for_termination();
    };

    auto timer = Core::ElapsedTimer::start_new();
    for (;;) {
        int tracing_started = 0;
        if (notify_check(notification_token, &tracing_started) != NOTIFY_STATUS_OK)
            return Error::from_string_literal("Unable to check the xctrace startup notification");
        if (tracing_started)
            break;

        auto wait_result = TRY(Core::System::waitpid(profiler.pid(), WNOHANG));
        if (wait_result.pid != 0)
            return Error::from_string_literal("xctrace exited before profiling started");
        if (timer.elapsed_milliseconds() >= 30'000)
            return Error::from_string_literal("Timed out waiting for xctrace to start profiling");
        TRY(Core::System::sleep_ms(10));
    }

    dbgln("Launched {} process under Time Profiler; writing {}", server_name, output);
    stop_profiler.disarm();
    return CPUProfiler { move(profiler), nullptr };
#elif defined(AK_OS_LINUX)
    auto output = configured_output.value_or(ByteString::formatted("perf.data.{}", pid));

    auto control_socket = TRY(Core::System::socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0));
    auto acknowledgement_socket = TRY(Core::System::socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0));

    Vector<ByteString> arguments {
        "record"sv,
        "--pid"sv,
        ByteString::number(pid),
        "--output"sv,
        output,
        "--delay=-1"sv,
        ByteString::formatted("--control=fd:{},{}", control_socket[1].fd(), acknowledgement_socket[1].fd()),
    };
    auto profiler = TRY(Core::Process::spawn({
        .executable = "perf"sv,
        .search_for_executable_in_path = true,
        .arguments = arguments,
        .file_actions = {
            Core::FileAction::DupFd { .write_fd = control_socket[1].fd(), .fd = control_socket[1].fd() },
            Core::FileAction::DupFd { .write_fd = acknowledgement_socket[1].fd(), .fd = acknowledgement_socket[1].fd() },
        },
    }));
    control_socket[1].close();
    acknowledgement_socket[1].close();
    ArmedScopeGuard stop_profiler = [&] {
        (void)Core::System::kill(profiler.pid(), SIGINT);
        (void)profiler.wait_for_termination();
    };

    // perf acknowledges this command only after it has attached and configured its events.
    static constexpr Array<u8, 7> enable_command { 'e', 'n', 'a', 'b', 'l', 'e', '\n' };
    auto sent = TRY(Core::System::send(control_socket[0].fd(), enable_command.span(), MSG_NOSIGNAL));
    if (sent != enable_command.size())
        return Error::from_string_literal("Unable to enable perf profiling");

    Array<u8, 4> acknowledgement;
    size_t received = 0;
    while (received < acknowledgement.size()) {
        auto bytes_read = TRY(Core::System::read(acknowledgement_socket[0].fd(), acknowledgement.span().slice(received)));
        if (bytes_read == 0)
            return Error::from_string_literal("perf exited before profiling started");
        received += bytes_read;
    }
    if (acknowledgement != Array<u8, 4> { 'a', 'c', 'k', '\n' })
        return Error::from_string_literal("perf returned an invalid startup acknowledgement");

    // Keep the control socket open until perf exits. Some perf versions incorrectly abort the recording on POLLHUP.
    auto controller = TRY(Core::File::adopt_fd(control_socket[0].release(), Core::File::OpenMode::Write));

    dbgln("Launched {} process under perf; writing {}", server_name, output);
    stop_profiler.disarm();
    return CPUProfiler { move(profiler), move(controller) };
#else
    (void)server_name;
    (void)pid;
    (void)configured_output;
    return Error::from_string_literal("CPU profiling is only supported on macOS and Linux");
#endif
}

#if defined(AK_OS_MACOS) || defined(AK_OS_LINUX) || defined(AK_OS_WINDOWS)
static Optional<PlatformFeatures::FeatureProcess> feature_process_for(ProcessType process_type)
{
    switch (process_type) {
    case ProcessType::Compositor:
        return PlatformFeatures::FeatureProcess::Compositor;
    case ProcessType::VideoDecoderServer:
        return PlatformFeatures::FeatureProcess::VideoDecoderServer;
    case ProcessType::MediaServer:
        return PlatformFeatures::FeatureProcess::MediaServer;
    default:
        return {};
    }
}
#endif

// Whether a helper is one that --profile-process and --debug-process can name. The first helper of the named type gets
// the CPU profiler, and each waits for a debugger, neither of which is meant for one that answers a question and exits.
enum class MayBeInspected : u8 {
    No,
    Yes,
};

// Spawns the helper with the given function, which returns the Process to keep track of, and returns the helper's
// identity. The policy is the one the helper enters once it runs, read here for the systems that confine a process from
// outside.
template<typename SpawnFunction>
static ErrorOr<ChildIdentity> launch_helper_process(StringView server_name, Vector<ByteString> arguments, Sandbox::Policy const& sandbox_policy, IsPrivate is_private, SpawnFunction&& spawn, MayBeInspected may_be_inspected = MayBeInspected::Yes)
{
    auto process_type = WebView::process_type_from_name(server_name).value();
    auto const& browser_options = WebView::Application::browser_options();
    auto is_profiled = may_be_inspected == MayBeInspected::Yes && browser_options.profile_helper_process == process_type;
    auto runs_under_callgrind = is_profiled && browser_options.profile_tool == ProfileTool::Callgrind;

    // A policy handed to the wrong helper would confine it as the other one.
    VERIFY(server_name == ByteString::formatted("ladybird-{}", sandbox_policy.name));

    auto candidates = TRY(Application::the().helper_process_paths(server_name));

    if (runs_under_callgrind) {
        arguments.prepend({
            "--tool=callgrind"sv,
            "--instr-atstart=no"sv,
            ""sv, // Placeholder for the process path.
        });
    }

    if (may_be_inspected == MayBeInspected::Yes && browser_options.debug_helper_processes.contains_slow(process_type))
        arguments.append("--wait-for-debugger"sv);

    // Every helper is told whether to do without its sandbox, and where to find the Browser on a system that has it
    // look the Browser up by name.
    // NB: The helper is told to do without its half of the sandbox exactly when it is launched without the other half.
    RefPtr<Core::ProcessLaunchSandbox> launch_sandbox;
    if (browser_options.disable_sandbox == DisableSandbox::Yes)
        arguments.append("--disable-sandbox"sv);
    else
        launch_sandbox = TRY(Sandbox::prepare_launch(sandbox_policy));
    if (auto server = mach_server_name(); server.has_value()) {
        arguments.append("--mach-server-name"sv);
        arguments.append(server.value());
    }

    for (auto [i, path] : enumerate(candidates.paths)) {
        auto process_arguments = arguments;
        Core::ProcessSpawnOptions options { .name = server_name };
        options.sandbox = launch_sandbox;

        if (runs_under_callgrind) {
            options.executable = "valgrind"sv;
            options.search_for_executable_in_path = true;
            process_arguments[2] = path;
        } else {
            options.executable = path;
#if defined(AK_OS_LINUX)
            options.executable_fd = candidates.executable_fd_for(i);
#endif
        }

        OwnPtr<CrashReport> crash_report;
        OwnPtr<Core::File> crash_report_child_file;
#if defined(AK_OS_LINUX)
        Core::Handle crash_report_child_handle;
#endif
#if defined(AK_OS_MACOS) || defined(AK_OS_LINUX) || defined(AK_OS_WINDOWS)
        if (WebView::Application::web_content_options().is_test_mode == IsTestMode::No) {
            auto report = CrashReport::create(process_type);
            if (report.is_error()) {
                warnln("Could not prepare {} crash reporting: {}", server_name, report.error());
            } else {
                crash_report = report.release_value();
                if (auto feature_process = feature_process_for(process_type); feature_process.has_value())
                    crash_report->set_platform_features_description(WebView::Application::the().describe_platform_features_for_report(*feature_process));
#    if defined(AK_OS_WINDOWS)
                options.inherited_handles.append({ "crash-report"sv, crash_report->handle() });
#    else
#        if defined(AK_OS_LINUX)
                // A renderer may be made as a copy of the zygote, whose arguments are those of every renderer, so what
                // belongs to one renderer goes to it as a handle.
                if (process_type == ProcessType::WebContent) {
                    crash_report_child_handle = Core::Handle::adopt(TRY(Core::System::fcntl(crash_report->fd(), F_DUPFD_CLOEXEC, 0)));
                    options.inherited_handles.append({ "crash-report"sv, crash_report_child_handle });
                } else
#        endif
                {
                    // Reserve a distinct destination so dup2 clears close-on-exec
                    // in the child, including on the Linux fork/exec path.
                    auto child_fd = TRY(Core::System::fcntl(crash_report->fd(), F_DUPFD_CLOEXEC, 0));
                    crash_report_child_file = TRY(Core::File::adopt_fd(child_fd, Core::File::OpenMode::Write));
                    options.file_actions.append(Core::FileAction::DupFd { .write_fd = crash_report->fd(), .fd = child_fd });
                    process_arguments.append("--crash-report-fd"sv);
                    process_arguments.append(ByteString::number(crash_report_child_file->fd()));
                }
#    endif
            }
        }
#endif
#if defined(AK_OS_LINUX)
        OwnPtr<Sandbox::ConnectBroker> connect_broker;
        OwnPtr<Core::File> connect_broker_child_file;

        // The AudioServer cannot create a socket of its own. It connects to a name nothing listens on, and the
        // broker connects that socket to the audio daemon wherever it is at the time, so the daemon is found
        // without anyone knowing its address in advance, and found again should it move.
        // The CameraServer reaches the daemon that has the cameras the same way.
        if (process_type == ProcessType::AudioServer || process_type == ProcessType::CameraServer) {
            auto broker = process_type == ProcessType::AudioServer
                ? Sandbox::ConnectBroker::create(ByteString { AudioServer::brokered_audio_daemon_path }, [] { return audio_daemon_socket_path(); })
                : Sandbox::ConnectBroker::create(ByteString { CameraServer::brokered_camera_daemon_path }, [] { return camera_daemon_socket_path(); });
            if (broker.is_error()) {
                warnln("Could not start the {} connection broker: {}", server_name, broker.error());
            } else {
                connect_broker = broker.release_value();
                // Reserve a distinct destination so dup2 clears close-on-exec in the child.
                auto child_fd = TRY(Core::System::fcntl(connect_broker->helper_fd(), F_DUPFD_CLOEXEC, 0));
                connect_broker_child_file = TRY(Core::File::adopt_fd(child_fd, Core::File::OpenMode::ReadWrite));
                options.file_actions.append(Core::FileAction::DupFd { .write_fd = connect_broker->helper_fd(), .fd = child_fd });
                process_arguments.append("--connect-broker-fd"sv);
                process_arguments.append(ByteString::number(connect_broker_child_file->fd()));
            }
        }
#endif

        options.arguments = process_arguments;
        bool capture_output = WebView::Application::the().should_capture_web_content_output();
        auto result = spawn(options, capture_output);

        if (!result.is_error()) {
            auto process = result.release_value();
            process.set_is_private(is_private);
            if (crash_report)
                process.set_crash_report(crash_report.release_nonnull());
#if defined(AK_OS_LINUX)
            if (connect_broker)
                process.set_connect_broker(connect_broker.release_nonnull());
#endif
            if (launch_sandbox)
                process.set_launch_sandbox(launch_sandbox.release_nonnull());

            if (is_profiled && WebView::Application::the().claim_cpu_profiler(process_type)) {
                auto profiler = TRY(launch_cpu_profiler(server_name, process.pid(), browser_options.profile_output));
                WebView::Application::the().set_cpu_profiler_process(move(profiler.process), move(profiler.control_socket));
            }

            auto identity = WebView::Application::the().add_child_process(move(process));

            if (runs_under_callgrind) {
                dbgln();
                dbgln("\033[1;34mLaunched {} process under callgrind!\033[0m", server_name);
                dbgln("\033[1;36mRun `\033[4mcallgrind_control -i on\033[24m` to start instrumentation and `\033[4mcallgrind_control -i off\033[24m` stop it again.\033[0m");
                dbgln();
            }

            return identity;
        }

        if (i == candidates.paths.size() - 1) {
            warnln("Could not launch any of {}: {}", candidates.paths, result.error());
            return result.release_error();
        }
    }

    VERIFY_NOT_REACHED();
}

template<typename ClientType, typename... ClientArguments>
static ErrorOr<NonnullRefPtr<ClientType>> launch_server_process(
    StringView server_name,
    Vector<ByteString> arguments,
    Sandbox::Policy const& sandbox_policy,
    IsPrivate is_private,
    ClientArguments&&... client_arguments)
{
    RefPtr<ClientType> client;
    auto identity = TRY(launch_helper_process(server_name, move(arguments), sandbox_policy, is_private, [&](Core::ProcessSpawnOptions const& options, bool capture_output) -> ErrorOr<WebView::Process> {
        auto [process, new_client] = TRY(WebView::Process::spawn<ClientType>(WebView::process_type_from_name(server_name).value(), options, capture_output, forward<ClientArguments>(client_arguments)...));
        client = move(new_client);
        return move(process);
    }));

    if constexpr (requires { client->set_child_identity(ChildIdentity {}); })
        client->set_child_identity(identity);
    return client.release_nonnull();
}

// Launches a server that works for the given process, so that the server is listed with it, or with the site if it has one.
template<typename ClientType>
static ErrorOr<NonnullRefPtr<ClientType>> launch_server_process_for(Optional<u64> owner_child_id, IsPrivate is_private, StringView server_name, Vector<ByteString> arguments, Sandbox::Policy const& sandbox_policy, Optional<Utf16String> const& site = {}, MayBeInspected may_be_inspected = MayBeInspected::Yes)
{
    RefPtr<ClientType> client;
    auto spawn = [&](Core::ProcessSpawnOptions const& options, bool capture_output) -> ErrorOr<WebView::Process> {
        auto [process, new_client] = TRY(WebView::Process::spawn<ClientType>(WebView::process_type_from_name(server_name).value(), options, capture_output));
        process.set_owner_child_id(owner_child_id);
        if (site.has_value())
            process.set_site_url(URL::Parser::basic_parse(*site));
        client = move(new_client);
        return move(process);
    };
    auto identity = TRY(launch_helper_process(server_name, move(arguments), sandbox_policy, is_private, spawn, may_be_inspected));

    if constexpr (requires { client->set_child_identity(ChildIdentity {}); })
        client->set_child_identity(identity);
    return client.release_nonnull();
}

// Gives a new process its one connection to the font service. This is the first message it gets, so that every font
// question it asks, from any thread, can go out on that connection.
template<typename ClientType>
static ErrorOr<void> connect_to_font_service(ClientType& client)
{
    auto font_catalog = TRY(Application::font_service().clone_catalog());
    client.async_set_font_service(TRY(Application::font_service().connect()), move(font_catalog.file), font_catalog.size, font_catalog.generation);
    return {};
}

ErrorOr<NonnullRefPtr<WebView::WebContentClient>> launch_web_content_process(BrowsingSession& session, Web::PageId initial_page_id, Web::HTML::CrossProcessId root_navigable_id)
{
    auto const& browser_options = WebView::Application::browser_options();
    auto const& web_content_options = WebView::Application::web_content_options();

    Vector<ByteString> arguments;

    if (browser_options.headless_mode.has_value())
        arguments.append("--headless"sv);

    if (web_content_options.is_test_mode == WebView::IsTestMode::Yes)
        arguments.append("--test-mode"sv);
    if (web_content_options.log_all_js_exceptions == WebView::LogAllJSExceptions::Yes)
        arguments.append("--log-all-js-exceptions"sv);
    if (web_content_options.enable_http_memory_cache == WebView::EnableMemoryHTTPCache::Yes)
        arguments.append("--enable-http-memory-cache"sv);
    if (web_content_options.expose_experimental_interfaces == WebView::ExposeExperimentalInterfaces::Yes)
        arguments.append("--expose-experimental-interfaces"sv);
    if (web_content_options.expose_internals_object == WebView::ExposeInternalsObject::Yes)
        arguments.append("--expose-internals-object"sv);
    if (web_content_options.collect_garbage_on_every_allocation == WebView::CollectGarbageOnEveryAllocation::Yes)
        arguments.append("--collect-garbage-on-every-allocation"sv);
    if (web_content_options.paint_viewport_scrollbars == PaintViewportScrollbars::No)
        arguments.append("--disable-scrollbar-painting"sv);
    if (web_content_options.file_scheme_urls_have_tuple_origins == FileSchemeUrlsHaveTupleOrigins::Yes)
        arguments.append("--tuple-file-origins"sv);

    if (auto const maybe_echo_server_port = web_content_options.echo_server_port; maybe_echo_server_port.has_value()) {
        arguments.append("--echo-server-port"sv);
        arguments.append(ByteString::number(maybe_echo_server_port.value()));
    }

    if (auto const maybe_https_echo_server_port = web_content_options.https_echo_server_port; maybe_https_echo_server_port.has_value()) {
        arguments.append("--https-echo-server-port"sv);
        arguments.append(ByteString::number(maybe_https_echo_server_port.value()));
    }

    if (web_content_options.default_time_zone.has_value()) {
        arguments.append("--default-time-zone");
        arguments.append(web_content_options.default_time_zone.value());
    }

    if (web_content_options.proxy_autoconfig_url.has_value())
        arguments.append(ByteString::formatted("--proxy-autoconfig-url={}", *web_content_options.proxy_autoconfig_url));

    auto client = TRY(launch_server_process<WebView::WebContentClient>("ladybird-render"sv, move(arguments), RendererSandbox::sandbox_policy(s_ladybird_resource_root), session.is_private(), session, initial_page_id, root_navigable_id));
    TRY(connect_to_font_service(*client));

    // The test-only messages live on their own endpoint pair, over a transport that only exists in test mode.
    if (web_content_options.is_test_mode == WebView::IsTestMode::Yes)
        TRY(client->connect_test_endpoint());

    client->send_browser_state();
    return client;
}

ErrorOr<NonnullRefPtr<ImageDecoderControlClient>> launch_image_decoder_process(u64 owner_child_id, IsPrivate is_private, Optional<Utf16String> const& site)
{
    return launch_server_process_for<ImageDecoderControlClient>(owner_child_id, is_private, "ladybird-image"sv, {}, ImageDecoder::sandbox_policy(), site);
}

bool webrtc_may_use_network()
{
    return Application::proxy_configuration().is_empty()
        && !Application::web_content_options().proxy_autoconfig_url.has_value()
        && ExtensionRegistry::webrtc_may_bypass_proxies();
}

static void terminate_webrtc_client_processes(Function<bool(Process const&)> const& should_terminate)
{
    Vector<u64> child_ids;
    Application::process_manager().for_each_process([&](Process& process) {
        if (process.type() == ProcessType::WebRTCClient && should_terminate(process))
            child_ids.append(process.child_id());
    });
    for (auto child_id : child_ids)
        (void)Application::process_manager().terminate_child(child_id, Core::Process::TerminationMode::Forceful);
}

void terminate_webrtc_client_processes()
{
    terminate_webrtc_client_processes([](auto const&) { return true; });
}

ErrorOr<void> launch_webrtc_client_process(WebContentClient& client, IPC::ChannelEnd<WebRTCClientServerEndpoint> const& helper_end)
{
    // A renderer only asks again once it has lost its helper, so one that is still around is on its way out. Never let
    // a renderer hold more than one.
    terminate_webrtc_client_processes([&](auto const& process) { return process.owner_child_id() == client.child_id(); });

    Vector<ByteString> arguments;
    // Without the network, the helper cannot reveal the user's address.
    auto network_access = WebRTCClient::NetworkAccess::Allowed;
    if (!webrtc_may_use_network()) {
        arguments.append("--disable-network"sv);
        network_access = WebRTCClient::NetworkAccess::Denied;
    }

    // NB: The renderer's sandbox does not let it spawn processes, so the Browser launches the helper.
    TRY(launch_helper_process("ladybird-webrtc"sv, move(arguments), WebRTCClient::sandbox_policy(network_access), client.is_private(), [&](Core::ProcessSpawnOptions const& options, bool capture_output) -> ErrorOr<WebView::Process> {
        auto process = TRY(WebView::Process::spawn_with_startup_channel(ProcessType::WebRTCClient, options, capture_output, helper_end.handle()));
        process.set_owner_child_id(client.child_id());
        return process;
    }));
    return {};
}

ErrorOr<NonnullRefPtr<AudioServerControlClient>> launch_audio_server_process(u64 owner_child_id, IsPrivate is_private)
{
    auto const& browser_options = WebView::Application::browser_options();

    Vector<ByteString> arguments;
    if (browser_options.headless_mode.has_value())
        arguments.append("--headless"sv);

    return launch_server_process_for<AudioServerControlClient>(owner_child_id, is_private, "ladybird-audio"sv, arguments, AudioServer::sandbox_policy());
}

static ErrorOr<NonnullRefPtr<CameraServerControlClient>> launch_camera_server_process(u64 owner_child_id, IsPrivate is_private)
{
    auto const& browser_options = WebView::Application::browser_options();

    Vector<ByteString> arguments;
    if (browser_options.headless_mode.has_value())
        arguments.append("--headless"sv);

    return launch_server_process_for<CameraServerControlClient>(owner_child_id, is_private, "ladybird-camera"sv, arguments, CameraServer::sandbox_policy());
}

// NB: Tests script the synthetic sources, which a server that captures the screen would take for misbehaviour.
bool screen_capture_server_uses_synthetic_sources()
{
    return WebView::Application::browser_options().headless_mode.has_value() || WebView::Application::web_content_options().is_test_mode == IsTestMode::Yes;
}

ErrorOr<NonnullRefPtr<ScreenCaptureServerControlClient>> launch_screen_capture_server_process(u64 owner_child_id, IsPrivate is_private)
{
    Vector<ByteString> arguments;
    if (screen_capture_server_uses_synthetic_sources())
        arguments.append("--headless"sv);

    return launch_server_process_for<ScreenCaptureServerControlClient>(owner_child_id, is_private, "ladybird-screen"sv, arguments, ScreenCaptureServer::sandbox_policy());
}

ErrorOr<NonnullRefPtr<MediaClient::MediaServerControllerClient>> launch_media_server_process(u64 owner_child_id, IsPrivate is_private)
{
    Vector<ByteString> arguments;
    arguments.append(ByteString::formatted("--platform-features={}", WebView::Application::the().platform_features_for(PlatformFeatures::FeatureProcess::MediaServer).to_byte_string()));
    return launch_server_process_for<MediaClient::MediaServerControllerClient>(owner_child_id, is_private, "ladybird-media"sv, arguments, MediaServer::sandbox_policy());
}

static NeverDestroyed<Vector<WeakPtr<VideoDecoderServerControlClient>>> s_video_decoder_servers;

// A GPU driver failure tends to take every running VideoDecoderServer with it, some by crashing and others by stalling
// until they are found stuck, so the window covers the time it takes to find one stuck.
static NeverDestroyed<RecentLossCounter> s_recent_video_decoder_server_losses {
    3u, AK::Duration::from_seconds(45), AK::Duration::from_seconds(15)
};

// A server that is only asked what it can decode has a count of its own, so that losing it does not keep pages from
// decoding. The next one is asked only once the last one is given up, so each loss counts.
static NeverDestroyed<RecentLossCounter> s_recent_video_decoder_capabilities_query_losses {
    3u, AK::Duration::from_seconds(45), AK::Duration::zero()
};

struct VideoDecoderServerLaunch {
    RecentLossCounter* recent_losses { nullptr };
    RecentLossCounter::Epoch epoch { 0 };
};
static NeverDestroyed<HashMap<u64, VideoDecoderServerLaunch>> s_video_decoder_server_launches;

static void video_decoder_server_was_lost(u64 child_id)
{
    if (auto launch = s_video_decoder_server_launches->take(child_id); launch.has_value())
        launch->recent_losses->record_loss(MonotonicTime::now_coarse(), launch->epoch);
}

void video_decoder_server_exited(u64 child_id, bool was_lost)
{
    if (was_lost)
        video_decoder_server_was_lost(child_id);
    s_video_decoder_server_launches->remove(child_id);
}

ErrorOr<NonnullRefPtr<VideoDecoderServerControlClient>> launch_video_decoder_server_process(Optional<u64> owner_child_id, IsPrivate is_private, Optional<Gfx::GpuDeviceIdentity> const& gpu_device_identity, Optional<Gfx::DrmRenderNode> gpu_render_node, VideoDecoderServerPurpose purpose)
{
    // The MediaServers decode in software instead until enough time has passed without losses.
    auto is_for_decoding = purpose == VideoDecoderServerPurpose::Decoding;
    auto& recent_losses = is_for_decoding ? *s_recent_video_decoder_server_losses : *s_recent_video_decoder_capabilities_query_losses;
    if (recent_losses.is_at_maximum(MonotonicTime::now_coarse()))
        return Error::from_string_literal("VideoDecoderServers were lost too often recently");

    auto const& browser_options = WebView::Application::browser_options();

    Vector<ByteString> arguments;
    if (browser_options.force_video_decoder_server == ForceVideoDecoderServer::Yes)
        arguments.append("--host-software-decoders"sv);
    if (gpu_device_identity.has_value()) {
        arguments.append("--gpu-device"sv);
        arguments.append(gpu_device_identity->to_byte_string());
    }
    if (gpu_render_node.has_value()) {
        arguments.append("--gpu-render-node"sv);
        arguments.append(gpu_render_node->to_byte_string());
    }
    arguments.append(ByteString::formatted("--platform-features={}", WebView::Application::the().platform_features_for(PlatformFeatures::FeatureProcess::VideoDecoderServer).to_byte_string()));

    auto server = TRY(launch_server_process_for<VideoDecoderServerControlClient>(owner_child_id, is_private, "ladybird-video"sv, arguments, VideoDecoderServer::sandbox_policy(), {}, is_for_decoding ? MayBeInspected::Yes : MayBeInspected::No));
    s_video_decoder_server_launches->set(server->child_id(), { &recent_losses, recent_losses.current_epoch() });
    s_video_decoder_servers->remove_all_matching([](auto const& weak_server) { return !weak_server; });
    s_video_decoder_servers->append(server->make_weak_ptr<VideoDecoderServerControlClient>());
    return server;
}

ErrorOr<void> query_video_decoder_capabilities(Optional<Gfx::GpuDeviceIdentity> const& gpu_device_identity, Optional<Gfx::DrmRenderNode> gpu_render_node, Function<void(IPC::ReplyOr<ByteBuffer>)> on_reply)
{
    auto server = TRY(launch_video_decoder_server_process({}, IsPrivate::No, gpu_device_identity, gpu_render_node, VideoDecoderServerPurpose::CapabilitiesQuery));
    IPC::RequestTerms terms;
    terms.time_limit = helper_response_timeout;
    auto end_server_on_reply = [server, on_reply = move(on_reply)](IPC::ReplyOr<ByteBuffer> reply) {
        if (reply.is_error() && reply.error() == IPC::ReplyError::TimedOut) {
            end_unresponsive_helper(*server);
        } else {
            // The server exits with this connection, unless it is stuck in the driver. It can be if it has not answered
            // yet, as when shut_down_video_decoder_servers() ended the connection, and also in letting go of the GPU.
            Application::process_manager().force_exit_after_timeout(server->child_id(), helper_response_timeout.to_milliseconds());
            server->shutdown();
        }
        on_reply(move(reply));
    };
    server->async_decoder_capabilities({ move(end_server_on_reply), move(terms) });
    return {};
}

void shut_down_video_decoder_servers()
{
    for (auto& weak_server : *s_video_decoder_servers) {
        if (weak_server)
            weak_server->shutdown();
    }
    s_video_decoder_servers->clear();
}

ErrorOr<NonnullRefPtr<WebView::CompositorClient>> launch_compositor_process(ByteString const& platform_features)
{
    auto const& web_content_options = WebView::Application::web_content_options();

    Vector<ByteString> arguments;

    if (web_content_options.cache_path.has_value()) {
        arguments.append("--cache-path"sv);
        arguments.append(web_content_options.cache_path.value());
    }
    arguments.append("--resource-root"sv);
    arguments.append(s_ladybird_resource_root);
    if (web_content_options.is_test_mode == WebView::IsTestMode::Yes)
        arguments.append("--test-mode"sv);
    if (web_content_options.expose_internals_object == WebView::ExposeInternalsObject::Yes)
        arguments.append("--expose-internals-object"sv);
    arguments.append(ByteString::formatted("--platform-features={}", platform_features));
    if (web_content_options.force_fontconfig == WebView::ForceFontconfig::Yes)
        arguments.append("--force-fontconfig"sv);
    if (auto gpu_device = WebView::Application::the().platform_presentation_gpu_device(); gpu_device.has_value()) {
        arguments.append("--gpu-device"sv);
        arguments.append(gpu_device->to_byte_string());
    }
    if (auto render_node = WebView::Application::the().platform_presentation_render_node(); render_node.has_value()) {
        arguments.append("--presentation-render-node"sv);
        arguments.append(render_node->to_byte_string());
    }
    if (auto modifiers = WebView::Application::the().platform_presentation_drm_format_modifiers(); !modifiers.is_empty()) {
        StringBuilder builder;
        for (auto modifier : modifiers) {
            if (!builder.is_empty())
                builder.append(',');
            builder.appendff("{:x}", modifier);
        }
        arguments.append("--drm-format-modifiers"sv);
        arguments.append(builder.to_byte_string());
    }

    auto client = TRY(launch_server_process<WebView::CompositorClient>("ladybird-gpu"sv, move(arguments), Compositor::sandbox_policy(s_ladybird_resource_root), IsPrivate::No));
    TRY(connect_to_font_service(*client));
    return client;
}

void apply_dns_settings(Requests::RequestControlClient& client)
{
    Vector<ByteString> exceptions;
    for (auto const& domain : Application::settings().dns_exceptions())
        exceptions.append(domain.to_byte_string());
    client.async_set_dns_exceptions(move(exceptions));

    Application::settings().dns_settings().visit(
        [&](SystemDNS) {
            client.async_set_use_system_dns();
        },
        [&](DNSOverTLS const& dns_over_tls) {
            dbgln("Setting DNS server to {}:{} with TLS ({} local dnssec)", dns_over_tls.server_address, dns_over_tls.port, dns_over_tls.validate_dnssec_locally ? "with" : "without");
            client.async_set_dns_server(dns_over_tls.server_address, dns_over_tls.port, true, dns_over_tls.validate_dnssec_locally);
        },
        [&](DNSOverUDP const& dns_over_udp) {
            dbgln("Setting DNS server to {}:{} ({} local dnssec)", dns_over_udp.server_address, dns_over_udp.port, dns_over_udp.validate_dnssec_locally ? "with" : "without");
            client.async_set_dns_server(dns_over_udp.server_address, dns_over_udp.port, false, dns_over_udp.validate_dnssec_locally);
        },
        [&](DNSOverHTTPS const& dns_over_https) {
            dbgln("Setting DNS server to https://{}:{}{} ({} local dnssec)", dns_over_https.server_address, dns_over_https.port, dns_over_https.path, dns_over_https.validate_dnssec_locally ? "with" : "without");
            client.async_set_dns_over_https_server(dns_over_https.server_address, dns_over_https.port, dns_over_https.path, dns_over_https.validate_dnssec_locally);
        });
}

// The files that a resource map has a RequestServer answer requests from, which its sandbox has to let it read. The
// RequestServer reports what is wrong with a map it cannot read, so one that names no files here is not an error.
static Vector<ByteString> files_that_requests_are_answered_from(StringView resource_map_path)
{
    Vector<ByteString> files;

    auto file = Core::File::open(resource_map_path, Core::File::OpenMode::Read);
    if (file.is_error())
        return files;
    auto content = file.value()->read_until_eof();
    if (content.is_error())
        return files;
    auto json = JsonValue::from_string(content.value());
    if (json.is_error() || !json.value().is_object())
        return files;

    auto substitutions = json.value().as_object().get_array("substitutions"sv);
    if (!substitutions.has_value())
        return files;
    for (auto const& entry : substitutions->values()) {
        if (!entry.is_object())
            continue;
        if (auto substituted_file = entry.as_object().get_string("file"sv); substituted_file.has_value())
            files.append(substituted_file->to_byte_string());
    }
    return files;
}

ErrorOr<NonnullRefPtr<Requests::RequestControlClient>> launch_request_server_process(ByteString const& cache_path, Optional<Utf16String> const& site, IsPrivate is_private, HTTPDiskCacheMode http_disk_cache_mode)
{
    auto const& request_server_options = Application::request_server_options();

    Vector<ByteString> arguments;

    arguments.append("--cache-path"sv);
    arguments.append(cache_path);

    for (auto const& certificate : request_server_options.certificates)
        arguments.append(ByteString::formatted("--certificate={}", certificate));

    arguments.append("--http-disk-cache-mode"sv);

    // The directory that the RequestServer keeps its disk cache in, which is the one place it writes to.
    // NB: The names have to match the ones the disk cache gives its directories in LibHTTP's Rust crate.
    Optional<ByteString> disk_cache_directory;
    switch (http_disk_cache_mode) {
    case HTTPDiskCacheMode::Disabled:
        arguments.append("disabled"sv);
        break;
    case HTTPDiskCacheMode::Enabled:
        arguments.append("enabled"sv);
        disk_cache_directory = LexicalPath { cache_path }.append("Cache"sv).string();
        break;
    case HTTPDiskCacheMode::Testing:
        arguments.append("testing"sv);
        disk_cache_directory = LexicalPath { cache_path }.append("TestCache"sv).string();
        break;
    }

    Vector<ByteString> substituted_files;
    if (request_server_options.resource_substitution_map_path.has_value()) {
        arguments.append(ByteString::formatted("--resource-map={}", *request_server_options.resource_substitution_map_path));
        substituted_files = files_that_requests_are_answered_from(*request_server_options.resource_substitution_map_path);
    }

    if (Application::web_content_options().is_test_mode == IsTestMode::Yes)
        arguments.append("--test-mode"sv);

    auto sandbox_policy = RequestServer::sandbox_policy(request_server_options.certificates, substituted_files, disk_cache_directory.map([](auto const& directory) -> StringView { return directory; }));

    RefPtr<Requests::RequestControlClient> client;
    TRY(launch_helper_process("ladybird-net"sv, move(arguments), sandbox_policy, is_private, [&](Core::ProcessSpawnOptions const& options, bool capture_output) -> ErrorOr<Process> {
        auto [process, new_client] = TRY(Process::spawn<Requests::RequestControlClient>(ProcessType::RequestServer, options, capture_output));
        if (site.has_value())
            process.set_site_url(URL::Parser::basic_parse(*site));
        client = move(new_client);
        return move(process);
    }));

    if (site.has_value())
        client->async_set_top_level_site(*site);
    client->async_set_disk_cache_settings(Application::settings().disk_cache_settings());
    auto observed_events = ExtensionWebRequests::observed_events(is_private);
    // NB: This is the first answer that the process gives. One that ends before it has to fail to launch, as it would
    //     otherwise be replaced over and over.
    auto response = send_sync_to_helper<Messages::RequestServerControl::SetWebRequestInterception>(*client, observed_events.before_request, observed_events.before_send_headers, observed_events.headers_received, observed_events.finished, observed_events.request_body_url_patterns, observed_events.observed_url_patterns, observed_events.proxy_url_patterns);
    if (!response)
        return Error::from_string_literal("The RequestServer ended as it was launched");
    client->async_set_proxy_configuration(Application::proxy_configuration());
    if (!Application::settings().dns_settings().has<SystemDNS>())
        apply_dns_settings(*client);

    return client.release_nonnull();
}

ErrorOr<RequestServerClientConnection> connect_new_request_server_client(BrowsingSession& session, RequestServer::SiteBinding site_binding)
{
    auto instance = TRY(RequestServerManager::the().browser_instance(session));
    return RequestServerManager::the().connect_new_client(*instance, session, site_binding);
}

MonotonicTime deadline_for_helper_response()
{
    // NB: A helper that waits for a debugger does not answer until the user lets it go on.
    if (!Application::browser_options().debug_helper_processes.is_empty())
        return MonotonicTime::now() + AK::Duration::from_seconds(60 * 60 * 24 * 365);
    return MonotonicTime::now() + helper_response_timeout;
}

void end_unresponsive_helper(IPC::ConnectionBase& connection)
{
    Optional<u64> child_id;
    Optional<ProcessType> process_type;
    Application::process_manager().for_each_process([&](Process& process) {
        if (process.client<IPC::ConnectionBase>() == &connection) {
            child_id = process.child_id();
            process_type = process.type();
        }
    });
    if (child_id.has_value()) {
        warnln("Ending a helper process that did not respond in time");
        (void)Application::process_manager().terminate_child(*child_id, Core::Process::TerminationMode::Forceful);
        if (process_type == ProcessType::VideoDecoderServer)
            video_decoder_server_was_lost(*child_id);
    }
    connection.shutdown();
}

IPC::ReplyCallback<void> expect_helper_to_reply(IPC::ConnectionBase& connection, Function<void()> on_reply)
{
    IPC::RequestTerms terms;
    // NB: A helper that waits for a debugger does not reply until the user lets it go on.
    if (Application::browser_options().debug_helper_processes.is_empty())
        terms.time_limit = helper_response_timeout;
    return { [connection = connection.make_weak_ptr<IPC::ConnectionBase>(), on_reply = move(on_reply)](IPC::ReplyOr<void> reply) {
                if (!reply.is_error()) {
                    if (on_reply)
                        on_reply();
                } else if (auto strong_connection = connection.strong_ref(); strong_connection && reply.error() == IPC::ReplyError::TimedOut) {
                    end_unresponsive_helper(*strong_connection);
                }
            },
        move(terms) };
}

u64 allocate_audio_tab_id()
{
    static u64 s_next_audio_tab_id { 1 };
    return s_next_audio_tab_id++;
}

ErrorOr<void> ensure_audio_server_is_running(RefPtr<AudioServerControlClient>& controller, u64 owner_child_id, IsPrivate is_private)
{
    if (!is_helper_running(controller))
        controller = TRY(launch_audio_server_process(owner_child_id, is_private));
    return {};
}

ErrorOr<void> connect_new_audio_server_client(AudioServerControlClient& controller, u64 audio_tab_id, IPC::ChannelEnd<AudioServerEndpoint> client)
{
    if (!controller.is_open())
        return Error::from_string_literal("The AudioServer is gone");
    controller.async_connect_new_client(audio_tab_id, client, expect_helper_to_reply(controller));
    return {};
}

ErrorOr<void> ensure_camera_server_is_running(RefPtr<CameraServerControlClient>& controller, u64 owner_child_id, IsPrivate is_private)
{
    if (!is_helper_running(controller))
        controller = TRY(launch_camera_server_process(owner_child_id, is_private));
    return {};
}

ErrorOr<void> connect_new_camera_server_client(CameraServerControlClient& controller, u64 tab_id, IPC::ChannelEnd<CameraServerEndpoint> client)
{
    if (!controller.is_open())
        return Error::from_string_literal("The CameraServer is gone");
    controller.async_connect_new_client(tab_id, client, expect_helper_to_reply(controller));
    return {};
}

namespace {

struct VideoDecoderServerHolder : public RefCounted<VideoDecoderServerHolder> {
    RefPtr<VideoDecoderServerControlClient> controller;
};

}

static void end_unresponsive_video_decoder_server(RefPtr<VideoDecoderServerControlClient>& controller)
{
    if (!controller)
        return;
    dbgln("Ending the VideoDecoderServer that its MediaServer found unresponsive");
    if (auto result = Application::process_manager().terminate_child(controller->child_id(), Core::Process::TerminationMode::Forceful); result.is_error())
        dbgln("Could not end the unresponsive VideoDecoderServer: {}", result.error());
    video_decoder_server_was_lost(controller->child_id());
    controller = nullptr;
}

static ErrorOr<void> connect_new_video_decoder_server_client(RefPtr<VideoDecoderServerControlClient>& controller, u64 owner_child_id, IsPrivate is_private, Application::CompositorGpuDevice const& gpu_device, IPC::ChannelEnd<VideoDecoderServerEndpoint> client, IPC::Reply<> reply)
{
    // A server serves one client and exits with it, so each client gets a server of its own.
    controller = TRY(launch_video_decoder_server_process(owner_child_id, is_private, gpu_device.identity, gpu_device.render_node, VideoDecoderServerPurpose::Decoding));
    controller->async_connect_new_client(client, expect_helper_to_reply(*controller, move(reply)));
    return {};
}

namespace {

struct AudioServerConnectorHolder : public RefCounted<AudioServerConnectorHolder> {
    explicit AudioServerConnectorHolder(AudioServerConnector connect)
        : connect(move(connect))
    {
    }

    AudioServerConnector connect;
};

}

ErrorOr<void> connect_new_media_server_client(RefPtr<MediaClient::MediaServerControllerClient>& controller, u64 owner_child_id, IsPrivate is_private, IPC::ChannelEnd<MediaServerEndpoint> client, AudioServerConnector connect_audio_server)
{
    // A server serves one client and exits with it, so each client gets a server of its own.
    controller = TRY(launch_media_server_process(owner_child_id, is_private));

    auto audio_server_connector = make_ref_counted<AudioServerConnectorHolder>(move(connect_audio_server));
    controller->on_request_audio_server_connection = [audio_server_connector](auto client) { return audio_server_connector->connect(move(client)); };
    // Each MediaServer has a VideoDecoderServer of its own, which lives as long as the controller holding it. The
    // server is launched once the Compositor has named the GPU that hardware decoders must output to, and once this
    // launch's probe has decided what the server may use there.
    auto video_decoder_server = make_ref_counted<VideoDecoderServerHolder>();
    controller->on_video_decoder_server_unresponsive = [video_decoder_server] {
        end_unresponsive_video_decoder_server(video_decoder_server->controller);
    };
    controller->on_request_video_decoder_server_connection = [video_decoder_server, owner_child_id, is_private](auto client, auto reply) {
        Application::the().when_compositor_gpu_device_is_known([video_decoder_server, owner_child_id, is_private, client = move(client), reply = move(reply)](auto const& gpu_device) mutable {
            Application::the().when_platform_features_are_current([video_decoder_server, owner_child_id, is_private, gpu_device, client = move(client), reply = move(reply)] mutable {
                if (auto result = connect_new_video_decoder_server_client(video_decoder_server->controller, owner_child_id, is_private, gpu_device, move(client), move(reply)); result.is_error())
                    warnln("Unable to connect a MediaServer to a VideoDecoderServer: {}", result.error());
            });
        });
    };

    controller->on_request_video_decoder_capabilities = [](auto reply) { Application::the().request_video_decoder_capabilities(move(reply)); };

    controller->async_set_video_decoder_capabilities(Application::the().video_decoder_capabilities());
    controller->async_connect_new_client(client, expect_helper_to_reply(*controller));
    return {};
}

}
