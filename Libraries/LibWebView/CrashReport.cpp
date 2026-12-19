/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/CharacterTypes.h>
#include <AK/Hex.h>
#include <AK/StringBuilder.h>
#include <LibCore/BrowserVersion.h>
#include <LibCore/CrashReportData.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibWebView/BuildInformation.h>
#include <LibWebView/CrashReport.h>
#include <LibWebView/CrashReportStore.h>
#if defined(AK_OS_LINUX)
#    include <AK/AnyOf.h>
#    include <LibCore/CrashReportDataLinux.h>
#    include <LibWebView/CrashSymbolizerClient.h>
#endif
#include <LibWebView/ProcessManager.h>
#include <LibWebView/SystemDescription.h>

#if defined(AK_OS_WINDOWS)
#    include <AK/Random.h>
#    include <LibCore/CrashHandler.h>
#    include <signal.h>

#    include <AK/Windows.h>
#else
#    include <fcntl.h>
#    include <signal.h>
#    include <sys/wait.h>
#    include <unistd.h>
#endif

namespace WebView {

using namespace Core::CrashReportData;

static DisableSandbox s_disable_sandbox { DisableSandbox::No };

void CrashReport::set_sandbox_is_disabled(DisableSandbox disable_sandbox)
{
    s_disable_sandbox = disable_sandbox;
}

static_assert(sizeof(VulkanDescription) + sizeof(WebGLDescription) <= maximum_build_description_length);

#if defined(AK_OS_WINDOWS)

ErrorOr<NonnullOwnPtr<CrashReport>> CrashReport::create(ProcessType process_type)
{
    static constexpr auto characters = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"sv;
    auto directory = Core::StandardPaths::tempfile_directory();
    for (size_t attempt = 0; attempt < 100; ++attempt) {
        StringBuilder builder;
        builder.appendff("{}/ladybird-crash-", directory);
        for (size_t i = 0; i < 6; ++i)
            builder.append(characters[get_random_uniform(characters.length())]);
        auto path = TRY(to_wide_string(builder.string_view()));
        auto* handle = CreateFileW(path.data(), GENERIC_READ | GENERIC_WRITE, 0, nullptr, CREATE_NEW,
            FILE_ATTRIBUTE_TEMPORARY | FILE_FLAG_DELETE_ON_CLOSE, nullptr);
        if (handle == INVALID_HANDLE_VALUE) {
            if (GetLastError() == ERROR_FILE_EXISTS)
                continue;
            return Error::from_windows_error();
        }
        auto file = TRY(Core::File::adopt_handle(Core::Handle::adopt(handle), Core::File::OpenMode::ReadWrite));
        return make<CrashReport>(move(file), process_type);
    }
    return Error::from_errno(EEXIST);
}

static StringView exception_name(u32 code)
{
    switch (code) {
    case static_cast<u32>(EXCEPTION_ACCESS_VIOLATION):
        return "EXCEPTION_ACCESS_VIOLATION"sv;
    case static_cast<u32>(EXCEPTION_ARRAY_BOUNDS_EXCEEDED):
        return "EXCEPTION_ARRAY_BOUNDS_EXCEEDED"sv;
    case static_cast<u32>(EXCEPTION_BREAKPOINT):
        return "EXCEPTION_BREAKPOINT"sv;
    case static_cast<u32>(EXCEPTION_DATATYPE_MISALIGNMENT):
        return "EXCEPTION_DATATYPE_MISALIGNMENT"sv;
    case static_cast<u32>(EXCEPTION_FLT_DENORMAL_OPERAND):
        return "EXCEPTION_FLT_DENORMAL_OPERAND"sv;
    case static_cast<u32>(EXCEPTION_FLT_DIVIDE_BY_ZERO):
        return "EXCEPTION_FLT_DIVIDE_BY_ZERO"sv;
    case static_cast<u32>(EXCEPTION_FLT_INEXACT_RESULT):
        return "EXCEPTION_FLT_INEXACT_RESULT"sv;
    case static_cast<u32>(EXCEPTION_FLT_INVALID_OPERATION):
        return "EXCEPTION_FLT_INVALID_OPERATION"sv;
    case static_cast<u32>(EXCEPTION_FLT_OVERFLOW):
        return "EXCEPTION_FLT_OVERFLOW"sv;
    case static_cast<u32>(EXCEPTION_FLT_STACK_CHECK):
        return "EXCEPTION_FLT_STACK_CHECK"sv;
    case static_cast<u32>(EXCEPTION_FLT_UNDERFLOW):
        return "EXCEPTION_FLT_UNDERFLOW"sv;
    case static_cast<u32>(EXCEPTION_ILLEGAL_INSTRUCTION):
        return "EXCEPTION_ILLEGAL_INSTRUCTION"sv;
    case static_cast<u32>(EXCEPTION_IN_PAGE_ERROR):
        return "EXCEPTION_IN_PAGE_ERROR"sv;
    case static_cast<u32>(EXCEPTION_INT_DIVIDE_BY_ZERO):
        return "EXCEPTION_INT_DIVIDE_BY_ZERO"sv;
    case static_cast<u32>(EXCEPTION_INT_OVERFLOW):
        return "EXCEPTION_INT_OVERFLOW"sv;
    case static_cast<u32>(EXCEPTION_INVALID_DISPOSITION):
        return "EXCEPTION_INVALID_DISPOSITION"sv;
    case static_cast<u32>(EXCEPTION_INVALID_HANDLE):
        return "EXCEPTION_INVALID_HANDLE"sv;
    case static_cast<u32>(EXCEPTION_NONCONTINUABLE_EXCEPTION):
        return "EXCEPTION_NONCONTINUABLE_EXCEPTION"sv;
    case static_cast<u32>(EXCEPTION_PRIV_INSTRUCTION):
        return "EXCEPTION_PRIV_INSTRUCTION"sv;
    case static_cast<u32>(EXCEPTION_SINGLE_STEP):
        return "EXCEPTION_SINGLE_STEP"sv;
    case static_cast<u32>(EXCEPTION_STACK_OVERFLOW):
        return "EXCEPTION_STACK_OVERFLOW"sv;
    case static_cast<u32>(STATUS_FATAL_APP_EXIT):
        return "STATUS_FATAL_APP_EXIT"sv;
    case static_cast<u32>(STATUS_HEAP_CORRUPTION):
        return "STATUS_HEAP_CORRUPTION"sv;
    case static_cast<u32>(STATUS_STACK_BUFFER_OVERRUN):
        return "STATUS_STACK_BUFFER_OVERRUN"sv;
    default:
        return "unknown"sv;
    }
}

static bool is_crash(int exit_status, FailureKind recorded_failure)
{
    if (exit_status == 1)
        return recorded_failure == FailureKind::MainReturnedError;
    return exit_status != 0 && static_cast<u32>(exit_status) != static_cast<u32>(STATUS_CONTROL_C_EXIT);
}

static void append_termination(StringBuilder& builder, int exit_status)
{
    auto code = static_cast<u32>(exit_status);
    if (code >= 0x80000000)
        builder.appendff("Termination exception: {}\nTermination exception code: {:#x}\n", exception_name(code), code);
    else
        builder.appendff("Exit code: {}\n", exit_status);
}

static void append_captured_reason(StringBuilder& builder, ReportHeader const& header)
{
    if (header.signal == SIGABRT) {
        builder.appendff("Captured signal: SIGABRT\nCaptured signal number: {}\n", SIGABRT);
        return;
    }
    if (!header.signal)
        return;
    auto code = static_cast<u32>(header.signal);
    builder.appendff("Captured exception: {}\nCaptured exception code: {:#x}\n", exception_name(code), code);
    if (code == static_cast<u32>(EXCEPTION_ACCESS_VIOLATION) || code == static_cast<u32>(EXCEPTION_IN_PAGE_ERROR)) {
        auto operation = "unknown"sv;
        if (header.code == 0)
            operation = "read"sv;
        else if (header.code == 1)
            operation = "write"sv;
        else if (header.code == 8)
            operation = "execute"sv;
        builder.appendff("Exception operation: {}\n", operation);
    }
}

Optional<int> CrashReport::exit_status_of_recorded_crash(ReportHeader const& header)
{
    if (header.signal == SIGABRT)
        return Core::CrashHandler::abort_exit_code;
    if (header.signal)
        return header.signal;
    if (header.assertion.kind == FailureKind::RustPanic)
        return static_cast<int>(STATUS_STACK_BUFFER_OVERRUN);
    return {};
}

#else

ErrorOr<NonnullOwnPtr<CrashReport>> CrashReport::create(ProcessType process_type)
{
#    if defined(AK_OS_LINUX)
    auto fd = TRY(Core::System::anon_create(record_size, O_CLOEXEC, Core::System::AllowSealing::Yes));
    auto file = TRY(Core::File::adopt_fd(fd, Core::File::OpenMode::ReadWrite));
    TRY(Core::System::fchmod(fd, 0600));
    TRY(Core::System::fcntl(fd, F_ADD_SEALS, static_cast<uintptr_t>(F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL)));
#    else
    auto pattern = ByteString::formatted("{}/ladybird-crash-XXXXXX", Core::StandardPaths::tempfile_directory());
    auto pattern_buffer = TRY(ByteBuffer::create_zeroed(pattern.length() + 1));
    pattern.bytes().copy_to(pattern_buffer);
    auto fd = TRY(Core::System::mkstemp({ reinterpret_cast<char*>(pattern_buffer.data()), pattern_buffer.size() }));
    // No scratch data survives on disk after the processes close their handles.
    auto file = TRY(Core::File::adopt_fd(fd, Core::File::OpenMode::ReadWrite));
    TRY(Core::System::unlink(StringView { pattern_buffer.bytes().trim(pattern.length()) }));
    TRY(Core::System::set_close_on_exec(fd, true));
#    endif
    return make<CrashReport>(move(file), process_type);
}

static StringView signal_name(int signal)
{
    switch (signal) {
    case SIGSEGV:
        return "SIGSEGV"sv;
    case SIGBUS:
        return "SIGBUS"sv;
    case SIGFPE:
        return "SIGFPE"sv;
    case SIGABRT:
        return "SIGABRT"sv;
    case SIGILL:
        return "SIGILL"sv;
    case SIGTRAP:
        return "SIGTRAP"sv;
    case SIGKILL:
        return "SIGKILL"sv;
#    ifdef SIGSYS
    case SIGSYS:
        return "SIGSYS"sv;
#    endif
    default:
        return "unknown"sv;
    }
}

// A process that was interrupted, asked to stop or killed did not crash.
static bool is_crash(int wait_status, FailureKind recorded_failure)
{
    if (WIFEXITED(wait_status) && WEXITSTATUS(wait_status) == 0)
        return false;
    if (WIFEXITED(wait_status) && WEXITSTATUS(wait_status) == 1)
        return recorded_failure == FailureKind::MainReturnedError;
    return !WIFSIGNALED(wait_status) || (WTERMSIG(wait_status) != SIGINT && WTERMSIG(wait_status) != SIGTERM && WTERMSIG(wait_status) != SIGKILL);
}

static void append_termination(StringBuilder& builder, int wait_status)
{
    if (WIFSIGNALED(wait_status))
        builder.appendff("Termination signal: {}\nTermination signal number: {}\n", signal_name(WTERMSIG(wait_status)), WTERMSIG(wait_status));
    else if (WIFEXITED(wait_status))
        builder.appendff("Exit code: {}\n", WEXITSTATUS(wait_status));
}

static void append_captured_reason(StringBuilder& builder, ReportHeader const& header)
{
    if (header.signal)
        builder.appendff("Captured signal: {}\nCaptured signal number: {}\nSignal code: {}\n", signal_name(header.signal), header.signal, header.code);
}

Optional<int> CrashReport::exit_status_of_recorded_crash(ReportHeader const& header)
{
    if (!header.signal)
        return {};
    return header.signal;
}

#endif

static void append_system_description(StringBuilder& builder)
{
    append_system_for_report(builder, describe_system_for_report());
    if (s_disable_sandbox == DisableSandbox::Yes)
        builder.append("Sandbox: off\n"sv);
}

ByteString CrashReport::describe_current_build(ProcessType process_type)
{
    StringBuilder builder;
    append_build_information_for_process(builder, process_type);
    append_system_description(builder);
    return builder.to_byte_string();
}

static bool read_record(Core::File& file, void* data, size_t size, u64 offset)
{
    if (file.seek(static_cast<i64>(offset), SeekMode::SetPosition).is_error())
        return false;
    return !file.read_until_filled({ data, size }).is_error();
}

#if defined(AK_OS_LINUX)
static Vector<ModuleFile> read_module_files(Core::File& file)
{
    u64 count = 0;
    if (!read_record(file, &count, sizeof(count), module_file_count_offset) || count == 0 || count > maximum_module_files)
        return {};
    Vector<ModuleFile> module_files;
    module_files.resize(count);
    if (!read_record(file, module_files.data(), count * sizeof(ModuleFile), module_files_offset))
        return {};
    for (auto& module_file : module_files) {
        module_file.path.last() = '\0';
        if (module_file.binary.size > module_file.binary.bytes.size())
            module_file.binary.size = 0;
    }
    return module_files;
}

static ModuleFile const* module_file_for(ReadonlySpan<ModuleFile> module_files, BinaryID const& binary)
{
    for (auto const& module_file : module_files) {
        if (module_file.binary.size && module_file.binary.size == binary.size && module_file.binary.bytes == binary.bytes)
            return &module_file;
    }
    return nullptr;
}

// Only the file's name goes into the report, never the directories it is installed in.
static Optional<StringView> module_file_name(ModuleFile const& module_file)
{
    StringView path { module_file.path.data(), strlen(module_file.path.data()) };
    auto name = path.substring_view(path.find_last('/').map([](size_t slash) { return slash + 1; }).value_or(0));
    if (name.is_empty() || name.length() > 128 || name.contains('\\') || !all_of(name, is_ascii_printable))
        return {};
    return name;
}
#endif

static bool frame_fits_its_record(ReportFrame const& frame)
{
    return frame.binary.size <= frame.binary.bytes.size() && frame.description_length <= frame.description.size();
}

#if defined(AK_OS_LINUX)
static Vector<BinaryID> binaries_loaded_in_this_process()
{
    Vector<BinaryID> binaries;
    dl_iterate_phdr([](dl_phdr_info* info, size_t, void* data) {
        auto binary = image_from_phdr_info(*info).binary;
        if (binary.size)
            static_cast<Vector<BinaryID>*>(data)->append(binary);
        return 0;
    },
        &binaries);
    return binaries;
}

// The symbolizer reads the symbols of the binaries that only the crashed process loaded, such as codecs and drivers, from
// the files that it recorded. A file that was replaced since has another build ID and names nothing.
static void name_frames_with_module_files(Span<ReportFrame> frames, ReadonlySpan<ModuleFile> module_files)
{
    auto loaded_binaries = binaries_loaded_in_this_process();
    Vector<CrashSymbolizerRequest> requests;
    Vector<ReportFrame*> requested_frames;
    for (auto& frame : frames) {
        if (!frame_fits_its_record(frame) || frame.description_length || !frame.binary.size)
            continue;
        auto is_loaded = any_of(loaded_binaries, [&](auto const& binary) {
            return binary.size == frame.binary.size && binary.bytes == frame.binary.bytes;
        });
        if (is_loaded)
            continue;
        auto const* module_file = module_file_for(module_files, frame.binary);
        if (!module_file)
            continue;
        StringView path { module_file->path.data(), strlen(module_file->path.data()) };
        // A request is one line of text, so a path must be printable to be one.
        if (!path.starts_with('/') || !all_of(path, is_ascii_printable))
            continue;
        requests.append({ path, frame.binary, frame.address });
        requested_frames.append(&frame);
    }

    auto names = name_frames_with_symbolizer(requests);
    for (size_t i = 0; i < requested_frames.size(); ++i) {
        if (names[i].has_value())
            describe_backtrace_frame(*requested_frames[i], { 0, names[i].value(), {}, 0, 0, false });
    }
}
#endif

static void append_compositor_devices(StringBuilder& builder, Core::File& file)
{
    auto append_field = [&](StringView label, ReadonlySpan<char> value) {
        if (!value[0])
            return;
        builder.append(label);
        for (auto ch : value) {
            if (!ch)
                break;
            builder.append(is_ascii_printable(ch) ? ch : '?');
        }
        builder.append('\n');
    };

    VulkanDescription vulkan;
    if (read_record(file, &vulkan, sizeof(vulkan), process_description_offset))
        append_field("Compositor Vulkan device: "sv, vulkan.device);
    WebGLDescription webgl;
    if (read_record(file, &webgl, sizeof(webgl), process_description_offset + sizeof(VulkanDescription))) {
        append_field("WebGL EGL render node: "sv, webgl.render_node);
        append_field("WebGL GL_RENDERER: "sv, webgl.renderer);
    }
}

ErrorOr<void> CrashReport::record_build_description(StringView description)
{
    if (description.length() > maximum_build_description_length)
        return Error::from_string_literal("The build description is too long to record");

    u32 length = description.length();
    TRY(m_file->seek(static_cast<i64>(build_description_offset), SeekMode::SetPosition));
    TRY(m_file->write_until_depleted({ &length, sizeof(length) }));
    TRY(m_file->write_until_depleted(description.bytes()));
    return {};
}

// Only text the browser itself could have recorded is trusted, as the record is a file like any other.
static Optional<ByteString> recorded_build_description(Core::File& file)
{
    u32 length = 0;
    if (!read_record(file, &length, sizeof(length), build_description_offset)
        || length == 0 || length > maximum_build_description_length)
        return {};

    auto buffer = ByteBuffer::create_uninitialized(length);
    if (buffer.is_error() || !read_record(file, buffer.value().data(), length, build_description_offset + sizeof(length)))
        return {};
    for (auto byte : buffer.value().bytes()) {
        if (byte != '\n' && !is_ascii_printable(byte))
            return {};
    }
    return ByteString::copy(buffer.value());
}

static Optional<StringView> assertion_prefix(FailureKind kind)
{
    switch (kind) {
    case FailureKind::None:
        return {};
    case FailureKind::Verification:
        return "Verification failed: "sv;
    case FailureKind::Assertion:
        return "Assertion failed: "sv;
    case FailureKind::RustPanic:
        return "Rust panic: "sv;
    case FailureKind::SandboxViolation:
        return "Sandbox violation: "sv;
    case FailureKind::MainReturnedError:
        return "Main returned error: "sv;
    case FailureKind::UnexpectedError:
        return "Unexpected error: "sv;
    }
    return {};
}

// A recovered browser crash passes the time it actually crashed, which can be long before the
// launch that formats and stores it.
ErrorOr<void> CrashReport::save(int exit_status, ByteString const& path, Optional<UnixDateTime> crashed_at)
{
    ReportHeader header;
    auto has_header = read_record(*m_file, &header, sizeof(header), 0) && header.magic == report_magic;
    if (!is_crash(exit_status, has_header ? header.assertion.kind : FailureKind::None))
        return {};

    auto crashed_time = crashed_at.value_or(UnixDateTime::now());
    if (!CrashReportStore::is_reportable_crash_time(crashed_time))
        crashed_time = UnixDateTime::now();

    StringBuilder builder;
    builder.appendff("{} crash report, format 1\nProcess: {}\n", BROWSER_NAME, process_name_from_type(m_process_type));
    if (auto time = crashed_time.to_string("%Y-%m-%dT%H:%M:%SZ"sv, UnixDateTime::LocalTime::No); !time.is_error())
        builder.appendff("Crashed at: {}\n", time.value());
    if (m_process_type == ProcessType::Browser) {
        // A browser is formatted by a later launch, which may be another build than the one that crashed.
        if (auto description = recorded_build_description(*m_file); description.has_value())
            builder.append(*description);
        else
            builder.append("Build information: unavailable, the browser that crashed did not record it\n"sv);
    } else {
        append_build_information_for_process(builder, m_process_type);
        builder.appendff("Process uptime (seconds): {}\n", (MonotonicTime::now() - m_started_at).to_seconds());
        append_system_description(builder);
    }
    // A process without features says so, which tells it apart from a report written before there were any.
    if (m_platform_features_description.is_empty())
        builder.append("Platform features: []\n"sv);
    else
        builder.append(m_platform_features_description);
    if (m_process_type == ProcessType::Compositor)
        append_compositor_devices(builder, *m_file);
    append_termination(builder, exit_status);

#if !defined(AK_OS_WINDOWS)
    SignalContext context;
    auto has_signal_context = has_header && header.signal && read_record(*m_file, &context, sizeof(context), signal_context_offset);
#endif
    Vector<ReportFrame> frames;
    size_t first_stack_frame = 0;
#if !defined(AK_OS_WINDOWS)
    if (has_signal_context) {
        frames.append({ .binary = context.program_counter.binary, .address = context.program_counter.address });
        frames.append({ .binary = context.return_address.binary, .address = context.return_address.address });
        first_stack_frame = frames.size();
    }
#endif
    if (has_header) {
        for (size_t i = 0; i < min(header.frame_count, maximum_frames); ++i) {
            ReportFrame frame;
            if (!read_record(*m_file, &frame, sizeof(frame), sizeof(header) + i * sizeof(frame)))
                break;
            frames.append(frame);
        }
    }
    for (auto& frame : frames) {
        if (frame_fits_its_record(frame) && !frame.description_length && frame.binary.size)
            symbolicate_frame(frame);
    }
#if defined(AK_OS_LINUX)
    auto module_files = read_module_files(*m_file);
    name_frames_with_module_files(frames, module_files);
#endif

    auto append_frame = [&](ReportFrame const& frame) {
        if (!frame_fits_its_record(frame)) {
            builder.append("unavailable\n"sv);
            return;
        }
        if (frame.binary.size)
            builder.appendff("{} {:#x}", encode_hex(frame.binary.bytes.span().trim(frame.binary.size)), frame.address);
        else
            builder.append("unavailable"sv);
        if (frame.description_length) {
            builder.append(' ');
            for (u32 i = 0; i < frame.description_length; ++i)
                builder.append(is_ascii_printable(frame.description[i]) ? frame.description[i] : '?');
        }
        builder.append('\n');
    };

    if (has_header) {
        append_captured_reason(builder, header);
#if !defined(AK_OS_WINDOWS)
        if (has_signal_context) {
            if (context.has_fault_address && (header.signal == SIGSEGV || header.signal == SIGBUS))
                builder.appendff("Fault address: {:#x}\n", context.fault_address);
            builder.append("Program counter: "sv);
            append_frame(frames[0]);
            builder.append(context.return_address_is_candidate ? "Return address candidate: "sv : "Return address: "sv);
            append_frame(frames[1]);
        }
#endif
        auto const& assertion = header.assertion;
        auto prefix = assertion_prefix(assertion.kind);
        if (prefix.has_value() && assertion.length <= assertion.message.size()) {
            builder.append(*prefix);
            for (u32 i = 0; i < assertion.length; ++i) {
                auto ch = assertion.message[i];
                builder.append(is_ascii_printable(ch) ? ch : '?');
            }
            if (assertion.truncated)
                builder.append(" [truncated]"sv);
            builder.append('\n');
        }
        if (header.executable.size <= header.executable.bytes.size())
            builder.appendff("Executable build ID: {}\n", encode_hex(header.executable.bytes.span().trim(header.executable.size)));
    }
    builder.append("\nNative stack (binary build ID, object address):\n"sv);
    auto stack_frames = frames.span().slice(first_stack_frame);
    for (size_t i = 0; i < stack_frames.size(); ++i) {
        builder.appendff("#{} ", i);
        append_frame(stack_frames[i]);
    }
    if (stack_frames.is_empty())
        builder.append("Unavailable: the process exited without a captured native stack.\n"sv);

#if defined(AK_OS_LINUX)
    Vector<ModuleFile const*> modules_of_frames;
    for (auto const& frame : frames) {
        if (!frame_fits_its_record(frame))
            continue;
        if (auto const* module_file = module_file_for(module_files, frame.binary); module_file && !modules_of_frames.contains_slow(module_file))
            modules_of_frames.append(module_file);
    }
    if (!modules_of_frames.is_empty()) {
        builder.append("\nModules (binary build ID, file name):\n"sv);
        for (auto const* module_file : modules_of_frames) {
            auto binary = module_file->binary.bytes.span().trim(module_file->binary.size);
            builder.appendff("{} {}\n", encode_hex(binary), module_file_name(*module_file).value_or("unavailable"sv));
        }
    }
#endif
    builder.append("\nStacks may be partial.\n"sv);

    m_saved_name = TRY(CrashReportStore { path }.store_report(m_process_type, builder.string_view(), crashed_time));
    return {};
}

#if !defined(AK_OS_MACOS) && !defined(AK_OS_LINUX) && !defined(AK_OS_WINDOWS)
void CrashReport::symbolicate_frame(ReportFrame&)
{
}

bool CrashReport::is_supported()
{
    return false;
}

#endif

}
