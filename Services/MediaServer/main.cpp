/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/ArgsParser.h>
#include <LibCore/CrashHandler.h>
#include <LibCore/EventLoop.h>
#include <LibCore/InheritedHandles.h>
#include <LibCore/Platform/TaskRole.h>
#include <LibCore/Platform/ThreadQoS.h>
#include <LibCore/Process.h>
#include <LibCore/StatsLog.h>
#include <LibCore/System.h>
#include <LibMain/Main.h>
#include <LibMediaCodecs/FFmpeg/BundledFFmpeg.h>
#include <LibMediaCodecs/FFmpeg/MallocTuning.h>
#include <LibPlatformFeatures/ProcessFeatures.h>
#include <MediaServer/Sandbox.h>

#if defined(AK_OS_LINUX) && !defined(AK_OS_ANDROID)
#    include <LibMediaCodecs/FFmpeg/SystemFFmpeg.h>
#elif defined(AK_OS_WINDOWS)
extern "C" bool ladybird_media_load_mfplat();
#endif

// Serves the connections of the process on the event loop of this thread, which runs once this returns 0.
extern "C" int media_server_initialize(ReadonlyBytes mach_server_name);

ErrorOr<int> ladybird_main(Main::Arguments arguments)
{
#if !defined(AK_OS_WINDOWS)
    MUST(Core::System::signal(SIGPIPE, SIG_IGN));
#endif

    AK::set_rich_debug_enabled(true);

    Media::FFmpeg::set_fixed_mmap_threshold();

    int crash_report_fd = -1;
    StringView mach_server_name;
    bool wait_for_debugger = false;
    bool disable_sandbox = false;

    StringView stats_log_directory;
    StringView platform_features;
    Core::ArgsParser args_parser;
    args_parser.add_option(stats_log_directory, "Directory for process statistics (JSON lines)", "stats-log-dir", 0, "path");
    args_parser.add_option(crash_report_fd, "Descriptor for anonymous crash diagnostics", "crash-report-fd", 0, "fd");
    args_parser.add_option(mach_server_name, "Mach server name", "mach-server-name", 0, "mach_server_name");
    args_parser.add_option(wait_for_debugger, "Wait for debugger", "wait-for-debugger");
    args_parser.add_option(disable_sandbox, "Disable process sandboxing", "disable-sandbox");
    args_parser.add_option(platform_features, "The platform features the Browser decided this process may use", "platform-features", 0, "feature,...");
    args_parser.parse(arguments);

    PlatformFeatures::ProcessFeatures::initialize_for_current_process(TRY(PlatformFeatures::ProcessFeatures::from_string(PlatformFeatures::FeatureProcess::MediaServer, platform_features)));

    auto stats_log = TRY(Core::StatsLog::create(stats_log_directory, "ladybird-media"sv));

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

    // FFmpeg's libraries load before the sandbox would keep them from reading their files, and the system library's
    // dependencies make syscalls the sandbox will not allow.
    TRY(Media::FFmpeg::load_bundled_ffmpeg());
#if defined(AK_OS_LINUX) && !defined(AK_OS_ANDROID)
    Media::FFmpeg::SystemFFmpeg::load();
#elif defined(AK_OS_WINDOWS)
    ladybird_media_load_mfplat();
#endif

    Core::CrashHandler::refresh_loaded_images();

    if (!disable_sandbox)
        TRY(MediaServer::apply_sandbox(mach_server_name));

    if (auto result = media_server_initialize(mach_server_name.bytes()); result != 0)
        return result;

    if (stats_log)
        stats_log->start_sampling();

    return event_loop.exec();
}
