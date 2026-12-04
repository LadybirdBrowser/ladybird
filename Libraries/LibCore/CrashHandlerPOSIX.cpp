/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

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

static bool read_stack_frame(FlatPtr address, FlatPtr (&frame)[2])
{
#if defined(AK_OS_MACOS)
    mach_vm_size_t size = 0;
    return mach_vm_read_overwrite(mach_task_self(), address, sizeof(frame), reinterpret_cast<mach_vm_address_t>(frame), &size) == KERN_SUCCESS && size == sizeof(frame);
#else
    return pread(s_memory_fd, frame, sizeof(frame), address) == sizeof(frame);
#endif
}

#if defined(AK_OS_MACOS) && ARCH(AARCH64)
static FlatPtr strip_return_address(FlatPtr address)
{
    register FlatPtr link_register asm("x30") = address;
    asm("xpaclri" : "+r"(link_register));
    return link_register;
}
#endif

ReportFrame CrashHandler::frame_for_address(FlatPtr address)
{
    ReportFrame frame;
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

u32 CrashHandler::capture_native_stack(void* context)
{
    FlatPtr program_counter = 0;
    FlatPtr frame_pointer = 0;
#if defined(AK_OS_LINUX)
    FlatPtr stack_pointer = 0;
#endif
#if defined(AK_OS_MACOS) && ARCH(AARCH64)
    auto const& registers = static_cast<ucontext_t*>(context)->uc_mcontext->__ss;
    program_counter = registers.__pc;
    frame_pointer = registers.__fp;
#elif defined(AK_OS_MACOS) && ARCH(X86_64)
    auto const& registers = static_cast<ucontext_t*>(context)->uc_mcontext->__ss;
    program_counter = registers.__rip;
    frame_pointer = registers.__rbp;
#elif defined(AK_OS_LINUX) && ARCH(X86_64)
    auto const& registers = static_cast<ucontext_t*>(context)->uc_mcontext;
    program_counter = registers.gregs[REG_RIP];
    frame_pointer = registers.gregs[REG_RBP];
    stack_pointer = registers.gregs[REG_RSP];
#elif defined(AK_OS_LINUX) && ARCH(AARCH64)
    auto const& registers = static_cast<ucontext_t*>(context)->uc_mcontext;
    program_counter = registers.pc;
    frame_pointer = registers.regs[29];
    stack_pointer = registers.sp;
#elif defined(AK_OS_LINUX) && ARCH(RISCV64)
    auto const& registers = static_cast<ucontext_t*>(context)->uc_mcontext;
    program_counter = registers.__gregs[REG_PC];
    frame_pointer = registers.__gregs[REG_S0];
    stack_pointer = registers.__gregs[REG_SP];
#else
    (void)context;
#endif

    // On RISC-V, the frame pointer points just past the saved frame pointer and return address.
    constexpr FlatPtr saved_frame_offset = ARCH(RISCV64) ? 2 * sizeof(FlatPtr) : 0;

    u32 frame_count = 0;
    [[maybe_unused]] bool has_binary_identity = false;
    for (; frame_count < maximum_frames && program_counter;) {
        auto frame = frame_for_address(program_counter);
        if (!write_record(&frame, sizeof(frame), sizeof(ReportHeader) + frame_count * sizeof(frame)))
            break;
        has_binary_identity |= frame.binary.size != 0;
        ++frame_count;
        FlatPtr saved_frame[2];
        if (!frame_pointer || frame_pointer % alignof(FlatPtr) || !read_stack_frame(frame_pointer - saved_frame_offset, saved_frame))
            break;
        // Stacks grow downwards on the supported architectures. Bound both the
        // depth and each step, and stop at corrupt/cyclic frame chains.
        if (saved_frame[0] <= frame_pointer || saved_frame[0] - frame_pointer > 8 * 1024 * 1024)
            break;
        frame_pointer = saved_frame[0];
        program_counter = saved_frame[1];
#if defined(AK_OS_MACOS) && ARCH(AARCH64)
        // Return addresses in system libraries may be pointer-authenticated.
        program_counter = strip_return_address(program_counter);
#endif
        if (program_counter)
            --program_counter; // Attribute return addresses to their call sites.
    }

#if defined(AK_OS_LINUX)
    // Without a usable frame chain, retain bounded candidate code addresses from the stack.
    if ((frame_count < 2 || !has_binary_identity) && stack_pointer && stack_pointer % alignof(FlatPtr) == 0) {
        Array<FlatPtr, 1024> stack_words;
        auto bytes_read = pread(s_memory_fd, stack_words.data(), sizeof(stack_words), stack_pointer);
        if (bytes_read >= static_cast<ssize_t>(sizeof(FlatPtr))) {
            auto words_read = static_cast<size_t>(bytes_read) / sizeof(FlatPtr);
            for (auto address : stack_words.span().slice(0, words_read)) {
                auto frame = frame_for_address(address);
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

    CrashHandler::record_crash(signal, info ? info->si_code : 0, context, sandbox_violation);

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
    // Resolve the memory-read and file-write entry points before a crash can
    // encounter lazy binding while the dynamic loader's locks are held.
    FlatPtr frame[2] {};
    if (!read_stack_frame(reinterpret_cast<FlatPtr>(&frame), frame))
        return Error::from_string_literal("Could not prepare crash stack capture");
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
    }
    __atomic_store_n(&s_refreshing_images, false, __ATOMIC_RELEASE);
}

}
