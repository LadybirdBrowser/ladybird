/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/ArgsParser.h>
#include <LibCore/CrashHandler.h>
#include <LibCore/EventLoop.h>
#include <LibCore/InheritedHandles.h>
#include <LibCore/Platform/MainDispatchQueue.h>
#include <LibCore/Platform/TaskRole.h>
#include <LibCore/Platform/ThreadQoS.h>
#include <LibCore/Process.h>
#include <LibCore/StatsLog.h>
#include <LibCore/System.h>
#include <LibMain/Main.h>
#include <ScreenCaptureServer/Sandbox.h>

// Makes the backend that captures the platform's sources, which reaches services that the sandbox closes.
extern "C" void screen_capture_server_create_platform_backend();
// Serves the connections of the process on the event loop of this thread, which runs once this returns 0. The sources
// are synthetic ones if asked for, and the platform's otherwise.
extern "C" int screen_capture_server_initialize(ReadonlyBytes mach_server_name, bool use_synthetic_sources);

ErrorOr<int> ladybird_main(Main::Arguments arguments)
{
#if !defined(AK_OS_WINDOWS)
    MUST(Core::System::signal(SIGPIPE, SIG_IGN));
#endif

    AK::set_rich_debug_enabled(true);

    int crash_report_fd = -1;
    StringView stats_log_directory;
    StringView mach_server_name;
    bool wait_for_debugger = false;
    bool disable_sandbox = false;
    bool is_headless = false;

    Core::ArgsParser args_parser;
    args_parser.add_option(stats_log_directory, "Directory for process statistics logs", "stats-log-dir", 0, "directory");
    args_parser.add_option(crash_report_fd, "Descriptor for anonymous crash diagnostics", "crash-report-fd", 0, "fd");
    args_parser.add_option(mach_server_name, "Mach server name", "mach-server-name", 0, "mach_server_name");
    args_parser.add_option(wait_for_debugger, "Wait for debugger", "wait-for-debugger");
    args_parser.add_option(disable_sandbox, "Disable process sandboxing", "disable-sandbox");
    args_parser.add_option(is_headless, "Capture synthetic sources instead of the screen", "headless");
    args_parser.parse(arguments);

#if defined(AK_OS_WINDOWS)
    if (auto crash_report = Core::take_inherited_handle("crash-report"sv); !crash_report.is_error()) {
        if (auto result = Core::CrashHandler::initialize(crash_report.value()); result.is_error())
            warnln("Could not install crash report handler: {}", result.error());
        (void)crash_report.release_value().release();
    }
#else
    if (crash_report_fd >= 0) {
        if (auto result = Core::CrashHandler::initialize(crash_report_fd); result.is_error())
            warnln("Could not install crash report handler: {}", result.error());
    }
#endif

    if (wait_for_debugger)
        Core::Process::wait_for_debugger_and_break();

    if (auto result = Core::Platform::adopt_foreground_application_task_role(); result.is_error())
        warnln("Could not adopt the foreground application task role: {}", result.error());
    if (auto result = Core::Platform::set_current_thread_qos(Core::Platform::ThreadQoS::UserInitiated); result.is_error())
        warnln("Could not set main thread QoS: {}", result.error());

    auto& event_loop = Core::EventLoop::initialize_for_current_thread();
#if defined(AK_OS_MACOS)
    // ScreenCaptureKit answers on the main dispatch queue.
    if (auto result = Core::Platform::drain_main_dispatch_queue_in_event_loop(); result.is_error())
        warnln("Unable to drain the main dispatch queue, so no capture will start: {}", result.error());
#endif
    auto stats_log = TRY(Core::StatsLog::create(stats_log_directory, "ladybird-screen"sv));

    if (!is_headless)
        screen_capture_server_create_platform_backend();
    if (!disable_sandbox)
        TRY(ScreenCaptureServer::apply_sandbox(mach_server_name));

    if (auto result = screen_capture_server_initialize(mach_server_name.bytes(), is_headless); result != 0)
        return result;

    if (stats_log)
        stats_log->start_sampling();

    return event_loop.exec();
}
