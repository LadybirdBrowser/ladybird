/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/Optional.h>
#include <AK/StackUnwinder.h>
#include <AK/StringView.h>
#include <AK/Vector.h>
#include <LibCore/CrashHandler.h>
#include <LibCore/CrashHandlerPlatform.h>
#include <LibCore/System.h>
#if defined(AK_OS_MACOS)
#    include <LibCore/CrashReportDataMacOS.h>
#    include <mach/mach.h>
#    include <mach/mach_vm.h>
#else
#    include <LibCore/CrashReportDataLinux.h>
#    include <fcntl.h>
#    include <sys/syscall.h>
#endif
#include <signal.h>
#include <sys/ucontext.h>
#include <unistd.h>

namespace Core {

using namespace CrashReportData;

// Unknown/JIT code, and code loaded since the last collection, is reported as unavailable, never as an arbitrary
// address that could contain page data.
struct ImageList {
    Array<Image, 2048> images;
    size_t count { 0 };
};
// A refresh fills the list that is not published, so a crash meanwhile still reads a complete one.
static Array<ImageList, 2> s_image_lists;
static ImageList const* s_published_image_list;
static bool s_refreshing_images;
static int s_report_fd = -1;
#if defined(AK_OS_LINUX)
static int s_memory_fd = -1;
static Optional<ByteString>& s_executable_path = *new Optional<ByteString>;
#endif
alignas(16) static Array<u8, 64 * 1024> s_signal_stack;

#if defined(AK_OS_MACOS)
static void collect_images(ImageList& list)
{
    list.count = 0;
    for (u32 i = 0; i < _dyld_image_count() && list.count < list.images.size(); i++) {
        auto image = image_at_index(i);
        if (i == 0 && !s_published_image_list)
            CrashHandler::set_executable(image.binary);
        if (image.end > image.start)
            list.images[list.count++] = image;
    }
}

#else
static int collect_image(dl_phdr_info* info, size_t, void* data)
{
    auto& list = *static_cast<ImageList*>(data);
    if (list.count >= list.images.size())
        return 1;
    auto image = image_from_phdr_info(*info);
    if (list.count == 0 && !s_published_image_list)
        CrashHandler::set_executable(image.binary);
    if (image.end > image.start)
        list.images[list.count++] = image;
    return 0;
}

static void collect_images(ImageList& list)
{
    list.count = 0;
    dl_iterate_phdr(collect_image, &list);
}

static int collect_module_file(dl_phdr_info* info, size_t, void* data)
{
    auto& files = *static_cast<Vector<ModuleFile>*>(data);
    if (files.size() == maximum_module_files)
        return 1;
    ModuleFile file { .binary = image_from_phdr_info(*info).binary };
    if (!file.binary.size)
        return 0;

    // The main program is the binary without a name.
    StringView path { info->dlpi_name, strlen(info->dlpi_name) };
    if (path.is_empty()) {
        if (!s_executable_path.has_value())
            return 0;
        path = s_executable_path.value();
    }
    if (!path.copy_characters_to_buffer(file.path.data(), file.path.size())) {
        auto file_name = path.substring_view(path.find_last('/').map([](size_t slash) { return slash + 1; }).value_or(0));
        (void)file_name.copy_characters_to_buffer(file.path.data(), file.path.size());
    }
    files.append(file);
    return 0;
}

static void record_module_files()
{
    // The first listing comes before the sandbox, which can refuse to look the executable up later.
    if (!s_executable_path.has_value()) {
        if (auto result = System::current_executable_path(); !result.is_error())
            s_executable_path = result.release_value();
    }
    Vector<ModuleFile> files;
    files.ensure_capacity(maximum_module_files);
    dl_iterate_phdr(collect_module_file, &files);
    u64 count = files.size();
    if (CrashHandler::write_record(files.data(), files.size() * sizeof(ModuleFile), module_files_offset))
        CrashHandler::write_record(&count, sizeof(count), module_file_count_offset);
}
#endif

bool CrashHandler::write_record(void const* data, size_t size, u64 offset)
{
    auto const* bytes = static_cast<u8 const*>(data);
    while (size) {
        auto written = pwrite(s_report_fd, bytes, size, static_cast<off_t>(offset));
        if (written < 0 && errno == EINTR)
            continue;
        if (written <= 0)
            return false;
        bytes += written;
        size -= written;
        offset += written;
    }
    return true;
}

void CrashHandler::record_vulkan_device(StringView device)
{
    if (s_report_fd < 0)
        return;
    VulkanDescription description;
    (void)device.copy_characters_to_buffer(description.device.data(), description.device.size());
    write_record(&description, sizeof(description), process_description_offset);
}

void CrashHandler::record_webgl_device(StringView render_node, StringView renderer)
{
    if (s_report_fd < 0)
        return;
    WebGLDescription description;
    (void)render_node.copy_characters_to_buffer(description.render_node.data(), description.render_node.size());
    (void)renderer.copy_characters_to_buffer(description.renderer.data(), description.renderer.size());
    write_record(&description, sizeof(description), process_description_offset + sizeof(VulkanDescription));
}

static bool read_stack_memory(FlatPtr address, FlatPtr* words, size_t byte_count)
{
#if defined(AK_OS_MACOS)
    mach_vm_size_t size = 0;
    return mach_vm_read_overwrite(mach_task_self(), address, byte_count, reinterpret_cast<mach_vm_address_t>(words), &size) == KERN_SUCCESS && size == byte_count;
#else
    return pread(s_memory_fd, words, byte_count, address) == static_cast<ssize_t>(byte_count);
#endif
}

static bool read_stack_frame(void*, FlatPtr address, FlatPtr* frame)
{
    return read_stack_memory(address, frame, 2 * sizeof(FlatPtr));
}

static CodeAddress code_address(FlatPtr address)
{
    CodeAddress frame;
    auto const* list = __atomic_load_n(&s_published_image_list, __ATOMIC_ACQUIRE);
    if (!list)
        return frame;
    for (size_t i = 0; i < list->count; ++i) {
        auto const& image = list->images[i];
        if (address >= image.start && address < image.end) {
            frame.binary = image.binary;
            frame.address = address - image.relocation;
            break;
        }
    }
    return frame;
}

ReportFrame CrashHandler::frame_for_address(FlatPtr address)
{
    auto location = code_address(address);
    return { .binary = location.binary, .address = location.address };
}

struct WrittenFrames {
    size_t count { 0 };
    bool has_binary_identity { false };
    FlatPtr caller_return_address { 0 };
};

// The walk has nothing to check the step to the outermost caller against, whose frame pointer is 0, so a report leaves
// that caller out.
static bool move_to_caller_with_frame_pointer(AK::StackFrameWalk& walk)
{
    return walk.move_to_caller() && walk.frame_pointer();
}

// Writes the frames that a walk finds, from the one it is at on, as the report's frames from `count` on.
static WrittenFrames write_frames_of_walk(AK::StackFrameWalk& walk, size_t count)
{
    WrittenFrames written { count };
    while (written.count < maximum_frames && walk.program_counter()) {
        auto frame = CrashHandler::frame_for_address(walk.program_counter());
        if (!CrashHandler::write_record(&frame, sizeof(frame), sizeof(ReportHeader) + written.count * sizeof(frame)))
            break;
        // The walk places the caller's program counter one byte before the address the call returns to.
        if (written.count == 1)
            written.caller_return_address = walk.program_counter() + 1;
        written.has_binary_identity |= frame.binary.size != 0;
        ++written.count;
        if (!move_to_caller_with_frame_pointer(walk))
            break;
    }
    return written;
}

// Continues a backtrace that lost its way at generated code with a walk's frames, and returns the report's frame count.
size_t CrashHandler::continue_backtrace_past_generated_code(ReadonlySpan<AK::AssertionBacktraceFrame> frames)
{
    // The walk starts in this function's own frame, a few frames below the one the backtrace starts at.
    AK::StackFrameWalk walk { reinterpret_cast<FlatPtr>(&continue_backtrace_past_generated_code), reinterpret_cast<FlatPtr>(__builtin_frame_address(0)), read_stack_frame, nullptr };
    constexpr size_t maximum_frames_below_backtrace = 16;
    for (size_t i = 0; walk.program_counter() != frames[0].address; ++i) {
        if (i == maximum_frames_below_backtrace || !move_to_caller_with_frame_pointer(walk) || !walk.program_counter())
            return frames.size();
    }

    // Keep the frames of the backtrace for as long as the walk finds them too.
    size_t count = 0;
    auto left_frame_of_walker = false;
    auto left_frame_in_no_image = false;
    auto left_first_frame_on_another_stack = false;
    for (;;) {
        // Inline entries precede their enclosing physical frame, and have its address.
        auto physical_frame = count;
        while (physical_frame < frames.size() && frames[physical_frame].is_inline)
            ++physical_frame;
        auto backtrace_ended = physical_frame == frames.size();
        if (backtrace_ended || frames[physical_frame].address != walk.program_counter()) {
            // A backtrace that goes on from a frame in no image had unwind information for it, as it has for a library
            // that was loaded after the images were listed. One that ends at the first frame on another stack stopped at
            // the switch of stacks, as macOS's does.
            auto backtrace_lost_its_way = left_frame_of_walker || ((left_frame_in_no_image || left_first_frame_on_another_stack) && backtrace_ended);
            if (!backtrace_lost_its_way || !walk.program_counter())
                return frames.size();
            break;
        }
        count = physical_frame + 1;

        left_frame_in_no_image = frame_for_address(walk.program_counter()).binary.size == 0;
        left_first_frame_on_another_stack = walk.moved_to_another_stack();
        if (!move_to_caller_with_frame_pointer(walk))
            return frames.size();
        left_frame_of_walker = walk.left_frame_of_walker();
    }

    return write_frames_of_walk(walk, count).count;
}

struct CrashHandler::NativeContext {
    FlatPtr program_counter { 0 };
    FlatPtr frame_pointer { 0 };
    FlatPtr stack_pointer { 0 };
    FlatPtr return_address { 0 };
    siginfo_t const* fault { nullptr };
};

static CrashHandler::NativeContext native_context(int signal, siginfo_t const* info, void* context)
{
    CrashHandler::NativeContext state;
    if (info && (signal == SIGSEGV || signal == SIGBUS)) {
#if defined(AK_OS_MACOS)
        if (info->si_code < SI_USER)
#else
        if (info->si_code > 0)
#endif
            state.fault = info;
    }
    if (!context)
        return state;
#if defined(AK_OS_MACOS) && ARCH(AARCH64)
    auto const& registers = static_cast<ucontext_t*>(context)->uc_mcontext->__ss;
    state.program_counter = AK::strip_pointer_authentication(registers.__pc);
    state.frame_pointer = registers.__fp;
    state.return_address = AK::strip_pointer_authentication(registers.__lr);
#elif defined(AK_OS_MACOS) && ARCH(X86_64)
    auto const& registers = static_cast<ucontext_t*>(context)->uc_mcontext->__ss;
    state.program_counter = registers.__rip;
    state.frame_pointer = registers.__rbp;
    state.stack_pointer = registers.__rsp;
#elif defined(AK_OS_LINUX) && ARCH(X86_64)
    auto const& registers = static_cast<ucontext_t*>(context)->uc_mcontext;
    state.program_counter = registers.gregs[REG_RIP];
    state.frame_pointer = registers.gregs[REG_RBP];
    state.stack_pointer = registers.gregs[REG_RSP];
#elif defined(AK_OS_LINUX) && ARCH(AARCH64)
    auto const& registers = static_cast<ucontext_t*>(context)->uc_mcontext;
    state.program_counter = AK::strip_pointer_authentication(registers.pc);
    state.frame_pointer = registers.regs[29];
    state.stack_pointer = registers.sp;
    state.return_address = AK::strip_pointer_authentication(registers.regs[30]);
#elif defined(AK_OS_LINUX) && ARCH(RISCV64)
    auto const& registers = static_cast<ucontext_t*>(context)->uc_mcontext;
    state.program_counter = registers.__gregs[REG_PC];
    state.frame_pointer = registers.__gregs[REG_S0];
    state.stack_pointer = registers.__gregs[REG_SP];
    state.return_address = registers.__gregs[REG_RA];
#endif
    return state;
}

void CrashHandler::record_signal_context(NativeContext const& state)
{
    SignalContext record;
    record.program_counter = code_address(state.program_counter);
    if (state.return_address)
        record.return_address = code_address(state.return_address);
#if ARCH(X86_64)
    // A frameless leaf can leave the frame pointer at its caller's frame, and the top stack word can be data.
    FlatPtr candidate = 0;
    if (!record.return_address.binary.size && state.stack_pointer && read_stack_memory(state.stack_pointer, &candidate, sizeof(candidate)))
        record.return_address = code_address(candidate);
    record.return_address_is_candidate = record.return_address.binary.size != 0;
#endif
    if (state.fault) {
        record.has_fault_address = 1;
        record.fault_address = reinterpret_cast<FlatPtr>(state.fault->si_addr);
    }
    write_record(&record, sizeof(record), signal_context_offset);
}

u32 CrashHandler::capture_native_stack(NativeContext* context)
{
    AK::StackFrameWalk walk { context->program_counter, context->frame_pointer, read_stack_frame, nullptr };
    [[maybe_unused]] auto [frame_count, has_binary_identity, caller_return_address] = write_frames_of_walk(walk, 0);

#if ARCH(X86_64)
    if (caller_return_address) {
        context->return_address = caller_return_address;
        record_signal_context(*context);
    }
#endif

#if defined(AK_OS_LINUX)
    // Without a usable frame chain, retain bounded candidate code addresses from the stack.
    auto stack_pointer = context->stack_pointer;
    if ((frame_count < 2 || !has_binary_identity) && stack_pointer && stack_pointer % alignof(FlatPtr) == 0) {
        Array<FlatPtr, 1024> stack_words;
        auto bytes_read = pread(s_memory_fd, stack_words.data(), sizeof(stack_words), stack_pointer);
        if (bytes_read >= static_cast<ssize_t>(sizeof(FlatPtr))) {
            auto words_read = static_cast<size_t>(bytes_read) / sizeof(FlatPtr);
            for (auto address : stack_words.span().slice(0, words_read)) {
                auto frame = frame_for_address(AK::strip_pointer_authentication(address));
                if (frame.binary.size == 0)
                    continue;
                // A full chain of unavailable frames must still leave room for binary identity.
                auto index = min(static_cast<size_t>(frame_count), maximum_frames - 1);
                if (!write_record(&frame, sizeof(frame), sizeof(ReportHeader) + index * sizeof(frame)))
                    break;
                frame_count = index + 1;
                if (frame_count == maximum_frames)
                    break;
            }
        }
    }

#endif
    return frame_count;
}

// A sandbox violation's description comes straight from the trapped thread, so a second thread trapped at the same
// moment can't replace it.
[[noreturn]] static void handle_fatal_signal_with_reason(int signal, siginfo_t* info, void* context, char const* sandbox_violation)
{
    if (!CrashHandler::begin_crash())
        _exit(128 + signal);

    auto state = native_context(signal, info, context);
    CrashHandler::record_crash(signal, info ? info->si_code : 0, &state, sandbox_violation);

    // Preserve signal termination and the operating system's crash handling.
    struct sigaction action {};
    action.sa_handler = SIG_DFL;
    sigemptyset(&action.sa_mask);
    sigaction(signal, &action, nullptr);
    sigset_t signals;
    sigemptyset(&signals);
    sigaddset(&signals, signal);
    sigprocmask(SIG_UNBLOCK, &signals, nullptr);
#if defined(AK_OS_LINUX)
    syscall(SYS_tgkill, getpid(), syscall(SYS_gettid), signal);
#else
    // Target the crashing thread before reaching the fallback exit.
    raise(signal);
#endif
    _exit(128 + signal);
}

// ASan's hook for a call to a noreturn function looks up the thread's stack bounds first, which the sandbox refuses in
// helper processes — so ASan would abort there before the report gets written. These handlers make that call, so they
// stay uninstrumented.
NO_SANITIZE_ADDRESS void CrashHandler::handle_fatal_signal(int signal, siginfo_t* info, void* context)
{
    handle_fatal_signal_with_reason(signal, info, context, nullptr);
}

NO_SANITIZE_ADDRESS void CrashHandler::handle_sandbox_violation(siginfo_t* info, void* context, char const* description)
{
    handle_fatal_signal_with_reason(SIGSYS, info, context, description);
}

ErrorOr<void> CrashHandler::initialize(Handle const& report)
{
    return initialize(report.fd());
}

ErrorOr<void> CrashHandler::initialize(int fd)
{
    TRY(Core::System::set_close_on_exec(fd, true));
    s_report_fd = fd;
#if defined(AK_OS_LINUX)
    // Open before sandboxing so stack reads remain available in helper processes.
    s_memory_fd = open("/proc/self/mem", O_RDONLY | O_CLOEXEC);
    if (s_memory_fd < 0)
        return Error::from_errno(errno);
#endif
    collect_images(s_image_lists[0]);
    __atomic_store_n(&s_published_image_list, &s_image_lists[0], __ATOMIC_RELEASE);
#if defined(AK_OS_LINUX)
    record_module_files();
#endif
    // Resolve the memory-read, frame-walk and file-write entry points before a crash can
    // encounter lazy binding while the dynamic loader's locks are held.
    FlatPtr frame[2] {};
    if (!read_stack_frame(nullptr, reinterpret_cast<FlatPtr>(&frame), frame))
        return Error::from_string_literal("Could not prepare crash stack capture");
    AK::StackFrameWalk walk { 0, reinterpret_cast<FlatPtr>(__builtin_frame_address(0)), read_stack_frame, nullptr };
    (void)walk.move_to_caller();
    if (pwrite(fd, frame, 0, 0) < 0)
        return Error::from_errno(errno);
    // Alternate stacks are per-thread. This protects main-thread stack overflow;
    // other threads still get the bounded handler when their stack is usable.
    stack_t stack {};
    stack.ss_sp = s_signal_stack.data();
    stack.ss_size = s_signal_stack.size();
    if (sigaltstack(&stack, nullptr) < 0)
        return Error::from_errno(errno);
    struct sigaction action {};
    action.sa_sigaction = CrashHandler::handle_fatal_signal;
    sigfillset(&action.sa_mask);
#if defined(AK_OS_LINUX)
    // A system call that the sandbox traps raises SIGSYS, and the kernel kills a process for a trap that arrives while
    // SIGSYS is blocked. musl's sigaction() for SIGABRT, which the handler makes, blocks signals with one.
    sigdelset(&action.sa_mask, SIGSYS);
#endif
    action.sa_flags = SA_SIGINFO | SA_ONSTACK;
    for (int signal : { SIGSEGV, SIGBUS, SIGFPE, SIGABRT, SIGILL, SIGTRAP }) {
        if (sigaction(signal, &action, nullptr) < 0)
            return Error::from_errno(errno);
    }
    CrashHandler::install_assertion_callbacks();
    return {};
}

void CrashHandler::refresh_loaded_images()
{
    auto const* published = __atomic_load_n(&s_published_image_list, __ATOMIC_ACQUIRE);
    if (!published)
        return;
    VERIFY(!__atomic_exchange_n(&s_refreshing_images, true, __ATOMIC_ACQUIRE));
    // A crash in progress may still be reading the unpublished list, if it loaded that before the last refresh.
    if (!CrashHandler::crash_has_begun()) {
        auto& list = published == &s_image_lists[0] ? s_image_lists[1] : s_image_lists[0];
        collect_images(list);
        __atomic_store_n(&s_published_image_list, &list, __ATOMIC_RELEASE);
#if defined(AK_OS_LINUX)
        record_module_files();
#endif
    }
    __atomic_store_n(&s_refreshing_images, false, __ATOMIC_RELEASE);
}

}
