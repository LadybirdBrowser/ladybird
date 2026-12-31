/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/CharacterTypes.h>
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
#include <LibWebView/StringFFI.h>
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

static bool is_crash(int exit_status, FailureKind recorded_failure)
{
    if (exit_status == 1)
        return recorded_failure == FailureKind::MainReturnedError;
    return exit_status != 0 && static_cast<u32>(exit_status) != static_cast<u32>(STATUS_CONTROL_C_EXIT);
}

static FFI::TerminationKind termination_kind(int exit_status)
{
    return static_cast<u32>(exit_status) >= 0x80000000 ? FFI::TerminationKind::Exception : FFI::TerminationKind::ExitCode;
}

static int termination_value(int exit_status)
{
    return exit_status;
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

// A process that was interrupted, asked to stop or killed did not crash.
static bool is_crash(int wait_status, FailureKind recorded_failure)
{
    if (WIFEXITED(wait_status) && WEXITSTATUS(wait_status) == 0)
        return false;
    if (WIFEXITED(wait_status) && WEXITSTATUS(wait_status) == 1)
        return recorded_failure == FailureKind::MainReturnedError;
    return !WIFSIGNALED(wait_status) || (WTERMSIG(wait_status) != SIGINT && WTERMSIG(wait_status) != SIGTERM && WTERMSIG(wait_status) != SIGKILL);
}

static FFI::TerminationKind termination_kind(int wait_status)
{
    if (WIFSIGNALED(wait_status))
        return FFI::TerminationKind::Signal;
    return WIFEXITED(wait_status) ? FFI::TerminationKind::ExitCode : FFI::TerminationKind::Unknown;
}

static int termination_value(int wait_status)
{
    return WIFSIGNALED(wait_status) ? WTERMSIG(wait_status) : WEXITSTATUS(wait_status);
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
    builder.append(describe_system_for_report());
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

#if defined(AK_OS_LINUX) || defined(AK_OS_WINDOWS)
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
#    if defined(AK_OS_WINDOWS)
        module_file.pdb_name.last() = '\0';
#    endif
        if (module_file.binary.size > module_file.binary.bytes.size())
            module_file.binary.size = 0;
    }
    return module_files;
}
#endif

#if defined(AK_OS_LINUX)
static ModuleFile const* module_file_for(ReadonlySpan<ModuleFile> module_files, BinaryID const& binary)
{
    for (auto const& module_file : module_files) {
        if (module_file.binary.size && module_file.binary.size == binary.size && module_file.binary.bytes == binary.bytes)
            return &module_file;
    }
    return nullptr;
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

template<size_t Size>
static FFI::FfiBytes ffi_text(Array<char, Size> const& text)
{
    return ffi_bytes({ text.data(), strnlen(text.data(), text.size()) });
}

static FFI::FfiBytes ffi_binary(BinaryID const& binary)
{
    return { binary.bytes.data(), min<size_t>(binary.size, binary.bytes.size()) };
}

static FFI::FfiCrashFrame ffi_frame(ReportFrame const& frame)
{
    if (!frame_fits_its_record(frame))
        return {};
    return { true, ffi_binary(frame.binary), frame.address, ffi_bytes({ frame.description.data(), frame.description_length }) };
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

    ByteString description;
    if (m_process_type == ProcessType::Browser) {
        // A browser is formatted by a later launch, which may be another build than the one that crashed.
        description = recorded_build_description(*m_file).value_or("Build information: unavailable, the browser that crashed did not record it\n"sv);
    } else {
        StringBuilder builder;
        append_build_information_for_process(builder, m_process_type);
        builder.appendff("Process uptime (seconds): {}\n", (MonotonicTime::now() - m_started_at).to_seconds());
        append_system_description(builder);
        description = builder.to_byte_string();
    }

    VulkanDescription vulkan;
    WebGLDescription webgl;
    if (m_process_type == ProcessType::Compositor) {
        if (!read_record(*m_file, &vulkan, sizeof(vulkan), process_description_offset))
            vulkan = {};
        if (!read_record(*m_file, &webgl, sizeof(webgl), process_description_offset + sizeof(VulkanDescription)))
            webgl = {};
    }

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
#if defined(AK_OS_LINUX) || defined(AK_OS_WINDOWS)
    auto module_files = read_module_files(*m_file);
#endif
#if defined(AK_OS_LINUX)
    name_frames_with_module_files(frames, module_files);
#endif

    Vector<FFI::FfiCrashFrame> ffi_frames;
    ffi_frames.ensure_capacity(frames.size());
    for (auto const& frame : frames)
        ffi_frames.unchecked_append(ffi_frame(frame));
    auto stack = ffi_frames.span().slice(first_stack_frame);

    Vector<FFI::FfiCrashModuleFile> ffi_module_files;
#if defined(AK_OS_LINUX) || defined(AK_OS_WINDOWS)
    ffi_module_files.ensure_capacity(module_files.size());
    for (auto const& module_file : module_files) {
        FFI::FfiCrashModuleFile ffi_module_file {
            .binary = ffi_binary(module_file.binary),
            .path = ffi_text(module_file.path),
            .pdb_name = {},
            .timestamp = 0,
            .image_size = 0,
        };
#    if defined(AK_OS_WINDOWS)
        ffi_module_file.pdb_name = ffi_text(module_file.pdb_name);
        ffi_module_file.timestamp = module_file.timestamp;
        ffi_module_file.image_size = module_file.image_size;
#    endif
        ffi_module_files.unchecked_append(ffi_module_file);
    }
#endif

    FFI::FfiCapturedCrash captured {};
    [[maybe_unused]] FFI::FfiCrashSignalContext ffi_context {};
    auto executable = ffi_binary(header.executable);
    if (has_header) {
        captured.signal = header.signal;
        captured.code = header.code;
        if (header.assertion.length <= header.assertion.message.size()) {
            captured.failure_kind = to_underlying(header.assertion.kind);
            captured.failure_message = ffi_bytes({ header.assertion.message.data(), header.assertion.length });
            captured.failure_message_is_truncated = header.assertion.truncated;
        }
        if (header.executable.size <= header.executable.bytes.size())
            captured.executable = &executable;
    }
#if !defined(AK_OS_WINDOWS)
    if (has_signal_context) {
        ffi_context = {
            .program_counter = ffi_frames[0],
            .return_address = ffi_frames[1],
            .return_address_is_candidate = context.return_address_is_candidate != 0,
            .has_fault_address = context.has_fault_address != 0,
            .fault_address = context.fault_address,
        };
        captured.context = &ffi_context;
    }
#endif

    auto process = process_name_from_type(m_process_type);
    FFI::FfiCrash crash {
        .browser_name = ffi_bytes(BROWSER_NAME ""sv),
        .process = ffi_bytes(process),
        .crashed_at = crashed_time.seconds_since_epoch(),
        .description = ffi_bytes(description),
        .platform_features = ffi_bytes(m_platform_features_description),
        .vulkan_device = ffi_text(vulkan.device),
        .webgl_render_node = ffi_text(webgl.render_node),
        .webgl_renderer = ffi_text(webgl.renderer),
        .termination_kind = termination_kind(exit_status),
        .termination_value = termination_value(exit_status),
        .captured = has_header ? &captured : nullptr,
        .stack = stack.data(),
        .stack_size = stack.size(),
        .module_files = ffi_module_files.data(),
        .module_file_count = ffi_module_files.size(),
    };
    ByteString text;
    FFI::webview_write_crash_report(&crash, &text, set_byte_string);

    m_saved_name = TRY(CrashReportStore { path }.store_report(m_process_type, text, crashed_time));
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
