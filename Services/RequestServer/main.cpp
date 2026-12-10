/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/Format.h>
#include <AK/StringView.h>
#include <AK/Vector.h>
#include <LibCore/ArgsParser.h>
#include <LibCore/CrashHandler.h>
#include <LibCore/InheritedHandles.h>
#include <LibCore/MimeData.h>
#include <LibCore/Platform/TaskRole.h>
#include <LibCore/Platform/ThreadQoS.h>
#include <LibCore/Process.h>
#include <LibCore/System.h>
#include <LibMain/Main.h>
#include <RequestServer/CertificateBundle.h>
#include <RequestServer/Sandbox.h>

#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h> // Needed because curl.h includes winsock2.h
#endif

#include <curl/curl.h>

#if !__has_feature(address_sanitizer) && !defined(__SANITIZE_ADDRESS__) && !defined(HAS_THREAD_SANITIZER)
#    include <mimalloc.h>
#endif

#if defined(__GLIBC__)
#    if __GLIBC_PREREQ(2, 33)
#        include <malloc.h>
#        define HAVE_MALLINFO2 1
#    endif
#endif

struct RequestServerBytes {
    u8 const* data { nullptr };
    size_t length { 0 };
};

// What the allocators of the process say about themselves. The Rust side declares the same structure.
struct RequestServerAllocatorStats {
    bool has_mimalloc_stats { false };
    size_t mimalloc_current_rss_bytes { 0 };
    size_t mimalloc_peak_rss_bytes { 0 };
    size_t mimalloc_current_commit_bytes { 0 };
    size_t mimalloc_peak_commit_bytes { 0 };
    bool has_malloc_stats { false };
    size_t malloc_arena_bytes { 0 };
    size_t malloc_allocated_bytes { 0 };
    size_t malloc_free_bytes { 0 };
    size_t malloc_mmap_bytes { 0 };
};

// What the service is started with. The Rust side declares the same structure.
struct RequestServerOptions {
    RequestServerBytes certificate_path;
    RequestServerBytes mach_server_name;
    RequestServerBytes http_disk_cache_mode;
    RequestServerBytes resource_map_path;
    RequestServerBytes cache_path;
    RequestServerBytes stats_log_directory;
    bool is_test_mode { false };
    // Whether libcurl wakes every transfer that waits for a connection once one can take more of them.
    bool curl_wakes_all_pending_transfers { false };

    // Guesses the MIME type of a file from its name. The bytes that it returns live as long as the process.
    RequestServerBytes (*guess_mime_type)(RequestServerBytes path) { nullptr };

    // Says what the allocators of the process report about themselves, for the stats log.
    void (*sample_allocators)(RequestServerAllocatorStats*) { nullptr };

    // Confines the process, once the service knows which files it answers requests from and where its disk cache is.
    // The service calls this before it starts any thread. Returns whether the process is confined.
    bool (*apply_sandbox)(void* context, RequestServerBytes const* substituted_files, size_t substituted_file_count, RequestServerBytes const* disk_cache_directory) { nullptr };
    void* sandbox_context { nullptr };
};

extern "C" int request_server_run(RequestServerOptions const*);

static RequestServerBytes to_ffi(StringView string)
{
    return { reinterpret_cast<u8 const*>(string.characters_without_null_termination()), string.length() };
}

static RequestServerBytes guess_mime_type(RequestServerBytes path)
{
    return to_ffi(Core::guess_mime_type_based_on_filename({ path.data, path.length }));
}

static void sample_allocators([[maybe_unused]] RequestServerAllocatorStats* stats)
{
#if !__has_feature(address_sanitizer) && !defined(__SANITIZE_ADDRESS__) && !defined(HAS_THREAD_SANITIZER)
    stats->has_mimalloc_stats = true;
    mi_process_info(nullptr, nullptr, nullptr, &stats->mimalloc_current_rss_bytes, &stats->mimalloc_peak_rss_bytes, &stats->mimalloc_current_commit_bytes, &stats->mimalloc_peak_commit_bytes, nullptr);
#endif
#ifdef HAVE_MALLINFO2
    auto info = mallinfo2();
    stats->has_malloc_stats = true;
    stats->malloc_arena_bytes = info.arena;
    stats->malloc_allocated_bytes = info.uordblks;
    stats->malloc_free_bytes = info.fordblks;
    stats->malloc_mmap_bytes = info.hblkhd;
#endif
}

namespace {

struct SandboxContext {
    StringView mach_server_name;
    Vector<ByteString> const& certificates;
    bool is_disabled { false };
};

}

static bool apply_sandbox(void* context, RequestServerBytes const* substituted_files, size_t substituted_file_count, RequestServerBytes const* disk_cache_directory)
{
    auto const& sandbox = *static_cast<SandboxContext const*>(context);
    if (sandbox.is_disabled)
        return true;

    Vector<ByteString> files;
    files.ensure_capacity(substituted_file_count);
    for (size_t i = 0; i < substituted_file_count; ++i)
        files.unchecked_append(ByteString { ReadonlyBytes { substituted_files[i].data, substituted_files[i].length } });

    Optional<StringView> directory;
    if (disk_cache_directory)
        directory = StringView { disk_cache_directory->data, disk_cache_directory->length };

    if (auto result = RequestServer::apply_sandbox(sandbox.mach_server_name, sandbox.certificates, files, directory); result.is_error()) {
        warnln("Could not apply the sandbox: {}", result.error());
        return false;
    }
    return true;
}

ErrorOr<int> ladybird_main(Main::Arguments arguments)
{
#if !defined(AK_OS_WINDOWS)
    MUST(Core::System::signal(SIGPIPE, SIG_IGN));
#endif

    AK::set_rich_debug_enabled(true);

    Vector<ByteString> certificates;
    StringView mach_server_name;
    StringView http_disk_cache_mode;
    StringView resource_map_path;
    StringView cache_path;
    bool wait_for_debugger = false;
    bool disable_sandbox = false;
    bool enable_test_mode = false;

    int crash_report_fd = -1;
    StringView stats_log_directory;
    Core::ArgsParser args_parser;
    args_parser.add_option(stats_log_directory, "Directory for process statistics (JSON lines)", "stats-log-dir", 0, "path");
    args_parser.add_option(crash_report_fd, "Descriptor for anonymous crash diagnostics", "crash-report-fd", 0, "fd");
    args_parser.add_option(certificates, "Path to a certificate file", "certificate", 'C', "certificate");
    args_parser.add_option(mach_server_name, "Mach server name", "mach-server-name", 0, "mach_server_name");
    args_parser.add_option(http_disk_cache_mode, "HTTP disk cache mode", "http-disk-cache-mode", 0, "mode");
    args_parser.add_option(resource_map_path, "Path to JSON file mapping URLs to local files", "resource-map", 0, "path");
    args_parser.add_option(cache_path, "Path to the profile cache", "cache-path", 0, "path");
    args_parser.add_option(wait_for_debugger, "Wait for debugger", "wait-for-debugger");
    args_parser.add_option(disable_sandbox, "Disable process sandboxing", "disable-sandbox");
    args_parser.add_option(enable_test_mode, "Enable test mode", "test-mode");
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

#if defined(AK_OS_LINUX)
    // The sandbox grants access to the bundle, so it's found before the sandbox is applied.
    if (certificates.is_empty()) {
        if (auto bundle = RequestServer::find_system_certificate_bundle(); bundle.has_value())
            certificates.append(bundle.release_value());
    }
#endif

    SandboxContext sandbox_context { mach_server_name, certificates, disable_sandbox };

    // FIXME: Update RequestServer to support multiple custom root certificates.
    RequestServerOptions options {
        .certificate_path = certificates.is_empty() ? RequestServerBytes {} : to_ffi(certificates.first()),
        .mach_server_name = to_ffi(mach_server_name),
        .http_disk_cache_mode = to_ffi(http_disk_cache_mode),
        .resource_map_path = to_ffi(resource_map_path),
        .cache_path = to_ffi(cache_path),
        .stats_log_directory = to_ffi(stats_log_directory),
        .is_test_mode = enable_test_mode,
#ifdef LIBCURL_WAKES_ALL_PENDING_TRANSFERS
        .curl_wakes_all_pending_transfers = true,
#endif
        .guess_mime_type = guess_mime_type,
        .sample_allocators = sample_allocators,
        .apply_sandbox = apply_sandbox,
        .sandbox_context = &sandbox_context,
    };
    return request_server_run(&options);
}
