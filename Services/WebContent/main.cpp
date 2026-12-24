/*
 * Copyright (c) 2020-2024, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/LexicalPath.h>
#include <LibAudio/ClientConnection.h>
#include <LibCamera/ClientConnection.h>
#include <LibCore/ArgsParser.h>
#include <LibCore/CrashHandler.h>
#include <LibCore/Environment.h>
#include <LibCore/EventLoop.h>
#include <LibCore/InheritedHandles.h>
#include <LibCore/LocalServer.h>
#include <LibCore/Platform/TaskRole.h>
#include <LibCore/Platform/ThreadQoS.h>
#include <LibCore/Process.h>
#include <LibCore/Resource.h>
#include <LibCore/StatsLog.h>
#include <LibCore/System.h>
#include <LibCore/TimeZone.h>
#if defined(AK_OS_LINUX)
#    include <LibCore/Zygote.h>
#endif
#include <LibCrypto/OpenSSL.h>
#include <LibCrypto/OpenSSLForward.h>
#include <LibFetch/Loader/GeneratedPagesLoader.h>
#include <LibGC/Heap.h>
#include <LibGfx/Font/SystemFallbackFonts.h>
#include <LibIPC/ConnectionFromClient.h>
#include <LibIPC/TransportHandle.h>
#include <LibMain/Main.h>
#include <LibMediaCodecs/FFmpeg/BundledFFmpeg.h>
#include <LibRequests/RequestClient.h>
#include <LibURL/Parser.h>
#include <LibUnicode/TimeZone.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/CSS/StyleScope.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/Internals/Internals.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/MediaCapture/ScreenCaptureStream.h>
#include <LibWeb/MediaClient/Client.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/Platform/RemoteImageCodecPlugin.h>
#include <LibWeb/WebAudio/AudioServerConnection.h>
#include <LibWeb/WebRTC/WebRTCAgent.h>
#include <LibWebCommon/WebView/Utilities.h>
#include <Services/RendererSandbox.h>
#include <WebContent/ConnectionFromClient.h>
#include <WebContent/PageClient.h>
#include <WebContent/WebContentCompositorHost.h>
#include <WebContent/WebDriverConnection.h>
#include <WebContent/Worker/WorkerThread.h>

#include <openssl/thread.h>

#include <LibIPC/SingleServer.h>

#if !defined(AK_OS_WINDOWS)
#    include <signal.h>
static void crash_signal_handler(int signo)
{
    char const* name;
    switch (signo) {
    case SIGSEGV:
        name = "SIGSEGV";
        break;
    case SIGBUS:
        name = "SIGBUS";
        break;
    case SIGFPE:
        name = "SIGFPE";
        break;
    case SIGABRT:
        name = "SIGABRT";
        break;
    case SIGILL:
        name = "SIGILL";
        break;
    default:
        name = "unknown";
        break;
    }
    warnln("\n\033[31;1mCRASH\033[0m: Received signal {} ({})", name, signo);
    dump_backtrace(2, 100);
#    if defined(LADYBIRD_PGO_GENERATE)
    // Writing the profile is not safe in a signal handler.
    Core::Process::stop_writing_profile_counters();
#    endif
    Core::Process::terminate_immediately((WebWorker::is_worker_thread() ? WebView::worker_thread_crash_exit_status : 128) + signo);
}

static void install_crash_signal_handlers()
{
    struct sigaction sa;
    sa.sa_handler = crash_signal_handler;
    sigemptyset(&sa.sa_mask);
    sa.sa_flags = SA_RESETHAND;
    sigaction(SIGSEGV, &sa, nullptr);
    sigaction(SIGBUS, &sa, nullptr);
    sigaction(SIGFPE, &sa, nullptr);
    sigaction(SIGABRT, &sa, nullptr);
    sigaction(SIGILL, &sa, nullptr);
}
#else
#    include <AK/Windows.h>
#    include <signal.h>

static StringView crash_exception_name(DWORD code)
{
    switch (code) {
    case EXCEPTION_ACCESS_VIOLATION:
        return "EXCEPTION_ACCESS_VIOLATION"sv;
    case EXCEPTION_ILLEGAL_INSTRUCTION:
        return "EXCEPTION_ILLEGAL_INSTRUCTION"sv;
    case EXCEPTION_STACK_OVERFLOW:
        return "EXCEPTION_STACK_OVERFLOW"sv;
    case EXCEPTION_INT_DIVIDE_BY_ZERO:
        return "EXCEPTION_INT_DIVIDE_BY_ZERO"sv;
    case EXCEPTION_IN_PAGE_ERROR:
        return "EXCEPTION_IN_PAGE_ERROR"sv;
    case EXCEPTION_BREAKPOINT:
        return "EXCEPTION_BREAKPOINT"sv;
    case EXCEPTION_PRIV_INSTRUCTION:
        return "EXCEPTION_PRIV_INSTRUCTION"sv;
    default:
        return "unknown"sv;
    }
}

// Runs only for exceptions nothing else handles, after the vectored handlers that recover from faults in compiled
// Wasm code have declined them.
static LONG WINAPI crash_exception_filter(EXCEPTION_POINTERS* exception)
{
    auto code = exception->ExceptionRecord->ExceptionCode;
    if (code == EXCEPTION_ACCESS_VIOLATION && exception->ExceptionRecord->NumberParameters >= 2) {
        auto operation = "executing"sv;
        if (exception->ExceptionRecord->ExceptionInformation[0] == 0)
            operation = "reading"sv;
        else if (exception->ExceptionRecord->ExceptionInformation[0] == 1)
            operation = "writing"sv;
        warnln("\n\033[31;1mCRASH\033[0m: Received exception {} ({:#x}) {} {:p}", crash_exception_name(code), code,
            operation, reinterpret_cast<void*>(exception->ExceptionRecord->ExceptionInformation[1]));
    } else {
        warnln("\n\033[31;1mCRASH\033[0m: Received exception {} ({:#x}) at {:p}", crash_exception_name(code), code,
            exception->ExceptionRecord->ExceptionAddress);
    }
    dump_backtrace(2, 100);
#    if defined(LADYBIRD_PGO_GENERATE)
    // Writing the profile is not safe in a crashed process.
    Core::Process::stop_writing_profile_counters();
#    endif
    Core::Process::terminate_immediately(static_cast<int>(code));
}

static void crash_abort_handler(int)
{
    warnln("\n\033[31;1mCRASH\033[0m: Received signal SIGABRT ({})", SIGABRT);
    dump_backtrace(2, 100);
#    if defined(LADYBIRD_PGO_GENERATE)
    // Writing the profile is not safe in a crashed process.
    Core::Process::stop_writing_profile_counters();
#    endif
    Core::Process::terminate_immediately(128 + SIGABRT);
}

static void install_crash_signal_handlers()
{
    // Leave room on an overflowed stack for the backtrace to be printed.
    ULONG stack_guarantee = 64 * KiB;
    SetThreadStackGuarantee(&stack_guarantee);
    SetUnhandledExceptionFilter(crash_exception_filter);
    (void)signal(SIGABRT, crash_abort_handler);
}
#endif

static ErrorOr<void> connect_to_resource_loader(GC::Heap& heap, IPC::TransportHandle const& handle, Optional<int> client_id, Optional<Utf16String> const& top_level_site);

// What the process keeps for as long as its event loop runs.
struct ProcessState {
    NonnullRefPtr<WebContent::ConnectionFromClient> client;
    OwnPtr<Core::StatsLog> stats_log;
};

// NB: NEVER_INLINE so that the locals of the setup are gone from the stack before the event loop runs. ladybird_main()
//     stays on the stack for the life of the process, below every collection. A collection from the outermost turn of
//     the event loop takes no roots from the stack, so no frame that is still on the stack then may hold the only
//     reference to a cell. Keep ladybird_main() down to what has to outlive the event loop, and never a cell.
NEVER_INLINE NO_STACK_PROTECTOR static ErrorOr<ProcessState> initialize_process(Main::Arguments arguments)
{
    WebView::platform_init();

    Web::Platform::EventLoopPlugin::install(*new Web::Platform::EventLoopPlugin);

    StringView mach_server_name {};
    Vector<ByteString> certificates;
    int crash_report_fd = -1;
    bool enable_test_mode = false;
    bool expose_experimental_interfaces = false;
    bool expose_internals_object = false;
    bool wait_for_debugger = false;
    bool log_all_js_exceptions = false;
    bool enable_http_memory_cache = false;
    bool collect_garbage_on_every_allocation = false;
    bool is_headless = false;
    bool disable_scrollbar_painting = false;
    bool disable_sandbox = false;
    StringView echo_server_port_string_view {};
    StringView https_echo_server_port_string_view {};
    StringView default_time_zone {};
    bool file_origins_are_tuple_origins = false;

    StringView stats_log_directory;
    Core::ArgsParser args_parser;
    args_parser.add_option(stats_log_directory, "Directory for process statistics (JSON lines)", "stats-log-dir", 0, "path");
    args_parser.add_option(crash_report_fd, "Descriptor for anonymous crash diagnostics", "crash-report-fd", 0, "fd");
    args_parser.add_option(enable_test_mode, "Enable test mode", "test-mode");
    args_parser.add_option(expose_experimental_interfaces, "Expose experimental IDL interfaces", "expose-experimental-interfaces");
    args_parser.add_option(expose_internals_object, "Expose internals object", "expose-internals-object");
    args_parser.add_option(certificates, "Path to a certificate file", "certificate", 'C', "certificate");
    args_parser.add_option(wait_for_debugger, "Wait for debugger", "wait-for-debugger");
    args_parser.add_option(mach_server_name, "Mach server name", "mach-server-name", 0, "mach_server_name");
    args_parser.add_option(log_all_js_exceptions, "Log all JavaScript exceptions", "log-all-js-exceptions");
    args_parser.add_option(enable_http_memory_cache, "Enable HTTP cache", "enable-http-memory-cache");
    args_parser.add_option(collect_garbage_on_every_allocation, "Collect garbage after every JS heap allocation", "collect-garbage-on-every-allocation");
    args_parser.add_option(disable_scrollbar_painting, "Don't paint horizontal or vertical viewport scrollbars", "disable-scrollbar-painting");
    args_parser.add_option(disable_sandbox, "Disable process sandboxing", "disable-sandbox");
    args_parser.add_option(echo_server_port_string_view, "Echo server port used in test internals", "echo-server-port", 0, "echo_server_port");
    args_parser.add_option(https_echo_server_port_string_view, "HTTPS echo server port used in test internals", "https-echo-server-port", 0, "https_echo_server_port");
    args_parser.add_option(is_headless, "Report that the browser is running in headless mode", "headless");
    args_parser.add_option(default_time_zone, "Default time zone", "default-time-zone", 0, "time-zone-id");
    args_parser.add_option(file_origins_are_tuple_origins, "Treat file:// URLs as having tuple origins", "tuple-file-origins");
    args_parser.add_option(Core::ArgsParser::Option {
        .argument_mode = Core::ArgsParser::OptionArgumentMode::Required,
        .help_string = "URL of a PAC file (not supported yet, requests fail)",
        .long_name = "proxy-autoconfig-url",
        .value_name = "url",
        .accept_value = [&](StringView value) {
            auto url = URL::Parser::basic_parse(value);
            if (!url.has_value())
                return false;
            Web::ResourceLoader::set_proxy_autoconfig_url(url.release_value());
            return true;
        },
    });

    args_parser.parse(arguments);

    // NB: A renderer that starts from its executable has its crash report from the start, so that a crash in the work
    //     below is reported too. A zygote has none, and each copy of it gets its own once it exists.
    auto install_crash_report_handler = [&] {
#if defined(AK_OS_WINDOWS)
        if (auto crash_report = Core::take_inherited_handle("crash-report"sv); !crash_report.is_error()) {
            if (auto result = Core::CrashHandler::initialize(crash_report.value()); result.is_error())
                warnln("Could not install crash report handler: {}", result.error());
            (void)crash_report.release_value().release();
        }
#else
#    if defined(AK_OS_LINUX)
        if (auto crash_report = Core::take_inherited_handle("crash-report"sv); !crash_report.is_error())
            crash_report_fd = crash_report.release_value().release();
#    endif
        if (crash_report_fd >= 0) {
            if (auto result = Core::CrashHandler::initialize(crash_report_fd); result.is_error())
                warnln("Could not install crash report handler: {}", result.error());
        }
#endif
    };
    install_crash_report_handler();

    if (!default_time_zone.is_empty()) {
        if (auto result = Core::TimeZone::set_current_time_zone(default_time_zone); result.is_error())
            dbgln("Failed to set default time zone: {}", result.error());
    }

    if (file_origins_are_tuple_origins)
        URL::set_file_scheme_urls_have_tuple_origins();

    WebContent::PageClient::set_is_headless(is_headless);

    if (enable_http_memory_cache)
        Web::Fetch::Fetching::set_http_memory_cache_enabled(true);

    Web::Painting::set_paint_viewport_scrollbars(!disable_scrollbar_painting);

    if (!echo_server_port_string_view.is_empty()) {
        if (auto maybe_echo_server_port = echo_server_port_string_view.to_number<u16>(); maybe_echo_server_port.has_value())
            Web::Internals::Internals::set_echo_server_port(maybe_echo_server_port.value());
        else
            VERIFY_NOT_REACHED();
    }

    if (!https_echo_server_port_string_view.is_empty()) {
        if (auto maybe_https_echo_server_port = https_echo_server_port_string_view.to_number<u16>(); maybe_https_echo_server_port.has_value())
            Web::Internals::Internals::set_https_echo_server_port(maybe_https_echo_server_port.value());
        else
            VERIFY_NOT_REACHED();
    }

    OPENSSL_TRY(OSSL_set_max_threads(nullptr, Core::System::hardware_concurrency()));

    Web::HTML::Window::set_enable_test_mode(enable_test_mode);
    Web::HTML::Window::set_internals_object_exposed(expose_internals_object);
    Web::HTML::WindowOrWorkerGlobalScopeMixin::set_experimental_interfaces_exposed(expose_experimental_interfaces);

    Web::Bindings::set_collect_garbage_on_every_allocation_in_new_agents(collect_garbage_on_every_allocation);
    Web::Bindings::initialize_agent(Web::HTML::AgentType::SimilarOriginWindow);
    auto& agent = Web::HTML::surrounding_agent();
    agent.fetch_executor = Web::Fetch::Fetching::create_inline_fetch_executor(agent.network_activity_observers);
    // See initialize_process() and ladybird_main() for what keeps this true.
    GC::Heap::the().set_outermost_event_loop_turn_holds_no_cells(true);

    if (log_all_js_exceptions) {
        Web::Bindings::set_log_all_javascript_exceptions(true);
    }

    // Load FFmpeg for received WebRTC audio and Web Audio track conversion before the sandbox blocks file access.
    TRY(Media::FFmpeg::load_bundled_ffmpeg());

    // Everything up to here is the same in every renderer of this Browser, and starts no thread. A zygote now waits to
    // be asked for renderers, and each one carries on from here as a copy of it, which shares the memory of that work.
    // What follows belongs to one renderer.
#if defined(AK_OS_LINUX)
    auto started_from = Core::Zygote::serve_if_started_as_zygote([] {
        Web::CSS::StyleScope::prepare_user_agent_rules_before_any_document();
    });
    if (started_from == Core::Zygote::StartedFrom::Zygote)
        install_crash_report_handler();
#endif

    auto stats_log = TRY(Core::StatsLog::create(stats_log_directory, "ladybird-render"sv));

    if (wait_for_debugger) {
        Core::Process::wait_for_debugger_and_break();
    }

    if (auto result = Core::Platform::adopt_foreground_application_task_role(); result.is_error())
        warnln("Could not adopt the foreground application task role: {}", result.error());
    // Match the UI process, but let its main thread win a tie, as WebKit does for its WebContent process.
    if (auto result = Core::Platform::set_current_thread_qos(Core::Platform::ThreadQoS::UserInteractive, -1); result.is_error())
        warnln("Could not set main thread QoS: {}", result.error());

    if (stats_log)
        GC::Heap::the().enable_stats();

    Core::CrashHandler::refresh_loaded_images();

    if (!disable_sandbox)
        TRY(RendererSandbox::apply_sandbox(mach_server_name));

    auto webcontent_client = TRY(IPC::take_over_accepted_client_from_system_server<WebContent::ConnectionFromClient>(mach_server_name, enable_test_mode));

    auto& heap = GC::Heap::the();
    webcontent_client->on_request_server_connection = [&heap](auto const& handle, auto client_id, auto const& top_level_site) {
        if (auto result = connect_to_resource_loader(heap, handle, client_id, top_level_site); result.is_error())
            dbgln("Failed to connect to resource loader: {}", result.error());
    };
    // Many processes never decode an image, so the Browser connects this one to a decoder when it first has one to decode.
    Web::Platform::ImageCodecPlugin::install(*new Web::Platform::RemoteImageCodecPlugin(
        [webcontent_client] -> ErrorOr<NonnullRefPtr<ImageDecoderClient::Client>> {
            return try_make_ref_counted<ImageDecoderClient::Client>(TRY(webcontent_client->request_image_decoder_transport()));
        },
        [webcontent_client] { webcontent_client->async_did_release_image_decoder(); }));

    MediaClient::Client::set_transport_factory([webcontent_client] {
        return webcontent_client->request_media_server_transport_handle();
    });
    // Microphones and the list of devices are reached through the AudioServer; this process never opens a device.
    Audio::ClientConnection::set_transport_factory([webcontent_client](auto callback) {
        callback(webcontent_client->request_audio_server_transport());
    });
    // Likewise for WebAudio's output, which plays through a connection of its own.
    Web::WebAudio::set_audio_server_transport_factory([webcontent_client] {
        return webcontent_client->request_audio_server_transport_handle();
    });
    // Likewise for cameras, which the CameraServer opens.
    Camera::ClientConnection::set_transport_factory([webcontent_client] {
        return webcontent_client->request_camera_server_transport();
    });
    // Displays are captured by the ScreenCaptureServer that Hub launches for this process, which Hub connects once.
    Web::MediaCapture::ScreenCaptureStream::set_transport_factory([webcontent_client] {
        return webcontent_client->request_screen_capture_server_transport_handle();
    });
    // The sandbox keeps this process from spawning the WebRTC helper, so the Browser launches one for it.
    Web::WebRTC::WebRTCAgent::set_transport_factory([webcontent_client] {
        return webcontent_client->request_webrtc_client_transport();
    });

    if (stats_log) {
        stats_log->start_sampling([&heap](JsonObject& values) {
            heap.add_stats(values);
            Web::HTML::main_thread_event_loop().add_stats(values);
            values.set("workers.agents"sv, Web::Bindings::worker_agent_count());
            values.set("fonts.system_fallback_cache_entries"sv, Gfx::system_fallback_font_cache_size());
        });
    }

    return ProcessState { move(webcontent_client), move(stats_log) };
}

// NB: NO_STACK_PROTECTOR, as is initialize_process(): see Core::Zygote::serve_if_started_as_zygote().
NO_STACK_PROTECTOR ErrorOr<int> ladybird_main(Main::Arguments arguments)
{
#if !defined(AK_OS_WINDOWS)
    MUST(Core::System::signal(SIGPIPE, SIG_IGN));
#endif

    AK::set_rich_debug_enabled(true);

    install_crash_signal_handlers();

    auto& event_loop = Core::EventLoop::initialize_for_current_thread();
    auto process_state = TRY(initialize_process(arguments));
    return event_loop.exec();
}

ErrorOr<void> connect_to_resource_loader(GC::Heap& heap, IPC::TransportHandle const& handle, Optional<int> client_id, Optional<Utf16String> const& top_level_site)
{
    auto transport = TRY(handle.create_transport());
    // Querying the client ID runs the event loop and could dispatch a request before the client is ready.
    auto request_client = client_id.has_value()
        ? TRY(try_make_ref_counted<Requests::RequestClient>(move(transport), *client_id))
        : TRY(try_make_ref_counted<Requests::RequestClient>(move(transport)));
    if (!Web::ResourceLoader::is_initialized())
        Web::ResourceLoader::initialize(heap);
    Web::ResourceLoader::the().set_client(top_level_site, move(request_client));
    return {};
}
