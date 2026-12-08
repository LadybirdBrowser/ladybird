/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibAudio/ClientConnection.h>
#include <LibCore/ArgsParser.h>
#include <LibCore/CrashHandler.h>
#include <LibCore/EventLoop.h>
#include <LibCore/InheritedHandles.h>
#include <LibCore/Platform/TaskRole.h>
#include <LibCore/Platform/ThreadQoS.h>
#include <LibCore/Process.h>
#include <LibCore/StatsLog.h>
#include <LibCore/System.h>
#include <LibIPC/SingleServer.h>
#include <LibMain/Main.h>
#include <LibMedia/DecoderRegistrations.h>
#include <LibMedia/RemoteVideoDecoder.h>
#include <LibMediaCodecs/AlphaVideoDecoders.h>
#include <LibMediaCodecs/FFmpeg/BundledFFmpeg.h>
#include <LibMediaCodecs/FFmpeg/MallocTuning.h>
#include <LibPlatformFeatures/ProcessFeatures.h>
#include <MediaServer/ConnectionFromClient.h>
#include <MediaServer/Sandbox.h>

#if defined(AK_OS_LINUX)
#    include <LibMediaCodecs/FFmpeg/SystemFFmpeg.h>
#endif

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
#if defined(AK_OS_LINUX)
    Media::FFmpeg::SystemFFmpeg::load();
#endif

    Media::install_video_decoders({ Media::raw_video_decoders(), Media::alpha_video_decoders(), Media::remote_video_decoders(), Media::platform_software_video_decoders(), Media::ffmpeg_video_decoders() });
    Media::install_audio_decoders({ Media::audio_decoders() });

    Core::CrashHandler::refresh_loaded_images();

    if (!disable_sandbox)
        TRY(MediaServer::apply_sandbox(mach_server_name));

    auto client = TRY(IPC::take_over_accepted_client_from_system_server<MediaServer::ConnectionFromClient>(
        mach_server_name, MediaServer::ConnectionFromClient::Role::Controller));

    // Every playback stream opens through the AudioServer; this process never reaches a device itself.
    Audio::ClientConnection::set_transport_factory([client](auto callback) {
        client->request_audio_server_transport(move(callback));
    });
    Media::RemoteVideoDecoder::set_server_broker(
        [client](auto callback) { client->request_video_decoder_server_transport(move(callback)); },
        [client] { client->report_unresponsive_video_decoder_server(); });

    if (stats_log)
        stats_log->start_sampling();

    return event_loop.exec();
}
