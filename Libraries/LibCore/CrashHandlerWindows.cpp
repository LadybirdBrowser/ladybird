/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/LexicalPath.h>
#include <LibCore/CrashHandler.h>
#include <LibCore/CrashHandlerPlatform.h>
#include <LibCore/CrashReportDataWindows.h>
#include <LibCore/System.h>
#include <signal.h>

#include <AK/Windows.h>

namespace Core {

using namespace CrashReportData;

static HANDLE s_report_handle = INVALID_HANDLE_VALUE;
static CONTEXT s_abort_context;
static CONTEXT s_unwind_context;
static bool s_context_follows_a_call;
static ReportFrame s_frame;
static Array<char, 256> s_executable_name;
static Array<void const*, maximum_module_files> s_recorded_modules;
static u64 s_recorded_module_count;

bool CrashHandler::write_record(void const* data, size_t size, u64 offset)
{
    auto const* bytes = static_cast<u8 const*>(data);
    while (size) {
        OVERLAPPED overlapped {};
        overlapped.Offset = static_cast<DWORD>(offset);
        overlapped.OffsetHigh = static_cast<DWORD>(offset >> 32);
        DWORD written = 0;
        if (!WriteFile(s_report_handle, bytes, static_cast<DWORD>(min(size, static_cast<size_t>(MiB))), &written, &overlapped) || written == 0)
            return false;
        bytes += written;
        size -= written;
        offset += written;
    }
    return true;
}

// Frames are only described by the thread that has claimed the backtrace, so no two threads record a module at once.
NEVER_INLINE static void record_module_file(void const* base)
{
    for (size_t i = 0; i < s_recorded_module_count; i++) {
        if (s_recorded_modules[i] == base)
            return;
    }
    if (s_recorded_module_count == s_recorded_modules.size())
        return;

    auto file = module_file_at_base(base);
    if (!file.path[0] && base == GetModuleHandleW(nullptr))
        file.path = s_executable_name;
    if (!CrashHandler::write_record(&file, sizeof(file), module_files_offset + s_recorded_module_count * sizeof(file)))
        return;
    s_recorded_modules[s_recorded_module_count] = base;
    s_recorded_module_count++;
    CrashHandler::write_record(&s_recorded_module_count, sizeof(s_recorded_module_count), module_file_count_offset);
}

NEVER_INLINE static void describe_address(FlatPtr address, ReportFrame& frame)
{
    void* base = nullptr;
    if (!RtlPcToFileHeader(reinterpret_cast<void*>(address), &base) || !base)
        return;
    Image image;
    if (!image_at_base(base, image) || address < image.start || address >= image.end)
        return;
    frame.binary = image.binary;
    frame.address = address - image.relocation;
    // A stack is worth more than the names of its modules, so a part of an image that cannot be read must not end it.
    __try {
        record_module_file(base);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
    }
}

ReportFrame CrashHandler::frame_for_address(FlatPtr address)
{
    ReportFrame frame;
    describe_address(address, frame);
    return frame;
}

NEVER_INLINE static DWORD64 read_stack_word(DWORD64 address)
{
    return *reinterpret_cast<DWORD64 const volatile*>(address);
}

static bool unwind_frame(CONTEXT& context)
{
    DWORD64 image_base = 0;
    auto* function = RtlLookupFunctionEntry(context.Rip, &image_base, nullptr);
    if (!function)
        return false;
    void* handler_data = nullptr;
    DWORD64 establisher_frame = 0;
    RtlVirtualUnwind(UNW_FLAG_NHANDLER, image_base, context.Rip, function, &context, &handler_data, &establisher_frame, nullptr);
    return true;
}

static u32 walk_stack(CONTEXT& context, bool first_frame_follows_a_call)
{
    ULONG_PTR stack_low = 0;
    ULONG_PTR stack_high = 0;
    GetCurrentThreadStackLimits(&stack_low, &stack_high);

    u32 frame_count = 0;
    u32 frames_without_unwind_info = 0;
    __try {
        while (frame_count < maximum_frames) {
            auto program_counter = context.Rip;
            if (!program_counter && frame_count)
                break;
            s_frame.binary.size = 0;
            s_frame.address = 0;
            s_frame.description_length = 0;
            if (program_counter)
                describe_address(frame_count || first_frame_follows_a_call ? program_counter - 1 : program_counter, s_frame);
            if (!CrashHandler::write_record(&s_frame, sizeof(s_frame), sizeof(ReportHeader) + frame_count * sizeof(s_frame)))
                break;
            ++frame_count;

            auto stack_pointer = context.Rsp;
            if (stack_pointer < stack_low || stack_pointer >= stack_high || stack_pointer % alignof(DWORD64))
                break;
            if (program_counter && unwind_frame(context)) {
                frames_without_unwind_info = 0;
            } else {
                if (++frames_without_unwind_info == 2 || stack_high - stack_pointer < sizeof(DWORD64))
                    break;
                context.Rip = read_stack_word(stack_pointer);
                context.Rsp = stack_pointer + sizeof(DWORD64);
            }
            if (context.Rsp <= stack_pointer)
                break;
        }
    } __except (EXCEPTION_EXECUTE_HANDLER) {
    }
    return frame_count;
}

u32 CrashHandler::capture_native_stack(void* context)
{
    s_unwind_context = *static_cast<CONTEXT const*>(context);
    return walk_stack(s_unwind_context, s_context_follows_a_call);
}

static LONG WINAPI handle_exception(EXCEPTION_POINTERS* pointers)
{
    auto const& record = *pointers->ExceptionRecord;
    if (!CrashHandler::begin_crash())
        TerminateProcess(GetCurrentProcess(), record.ExceptionCode);

    i32 code = 0;
    if ((record.ExceptionCode == EXCEPTION_ACCESS_VIOLATION || record.ExceptionCode == EXCEPTION_IN_PAGE_ERROR) && record.NumberParameters >= 1)
        code = static_cast<i32>(record.ExceptionInformation[0]);
    CrashHandler::record_crash(static_cast<i32>(record.ExceptionCode), code, pointers->ContextRecord, nullptr);
    TerminateProcess(GetCurrentProcess(), record.ExceptionCode);
    return EXCEPTION_CONTINUE_SEARCH;
}

static void handle_abort(int)
{
    if (!CrashHandler::begin_crash())
        TerminateProcess(GetCurrentProcess(), CrashHandler::abort_exit_code);

    RtlCaptureContext(&s_abort_context);
    unwind_frame(s_abort_context);
    s_context_follows_a_call = true;
    CrashHandler::record_crash(SIGABRT, 0, &s_abort_context, nullptr);
    TerminateProcess(GetCurrentProcess(), CrashHandler::abort_exit_code);
}

static void remember_executable_name()
{
    auto path = System::current_executable_path();
    if (path.is_error())
        return;
    auto name = LexicalPath::basename(path.value());
    (void)name.view().copy_characters_to_buffer(s_executable_name.data(), s_executable_name.size());
}

ErrorOr<void> CrashHandler::initialize(Handle const& report)
{
    TRY(Core::System::set_close_on_exec(report, true));
    s_report_handle = report.native();

    Image executable;
    if (image_at_base(GetModuleHandleW(nullptr), executable))
        set_executable(executable.binary);
    remember_executable_name();

    OVERLAPPED overlapped {};
    DWORD written = 0;
    if (!WriteFile(s_report_handle, &overlapped, 0, &written, &overlapped))
        return Error::from_windows_error();

    ULONG stack_guarantee = 64 * KiB;
    if (!SetThreadStackGuarantee(&stack_guarantee))
        return Error::from_windows_error();

    SetUnhandledExceptionFilter(handle_exception);
    if (signal(SIGABRT, handle_abort) == SIG_ERR)
        return Error::from_errno(errno);
    install_assertion_callbacks();
    return {};
}

void CrashHandler::refresh_loaded_images()
{
}

}
