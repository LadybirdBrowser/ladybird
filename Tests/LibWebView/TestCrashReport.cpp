/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "CrashingChild.h"
#include <AK/AssertionFailure.h>
#include <AK/FFIHelpers.h>
#include <AK/LexicalPath.h>
#include <AK/ScopeGuard.h>
#include <LibCore/CrashReportData.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibFileSystem/FileSystem.h>
#include <LibTest/TestCase.h>
#if defined(AK_OS_LINUX)
#    include <LibCore/CrashReportDataLinux.h>
#    include <LibWebView/CrashSymbolizerClient.h>
#endif
#include <LibWebView/ProcessManager.h>
#include <LibWebView/SystemDescription.h>
#include <fcntl.h>
#include <pthread.h>
#include <signal.h>
#include <sys/stat.h>
#include <sys/ucontext.h>

#if defined(TEST_CRASH_REPORT_LATE_LIBRARY)
#    include <dlfcn.h>
#endif

// Reads the text of a saved report by its lines.
struct SavedReport {
    ByteString text;

    ByteString header(StringView name) const
    {
        for (auto line : text.split_view('\n')) {
            if (line.starts_with(name) && line.substring_view(name.length()).starts_with(": "sv))
                return line.substring_view(name.length() + 2).trim_whitespace();
        }
        return {};
    }

    StringView stack() const
    {
        auto start = text.find("Native stack (binary build ID, object address):\n"sv);
        return start.has_value() ? text.view().substring_view(*start) : StringView {};
    }
};

#if defined(AK_OS_LINUX)
TEST_CASE(crash_scratch_has_fixed_size_and_allows_report_writes)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    auto fd = report->fd();
    // NB: Depending on vm.memfd_noexec, the kernel can also add F_SEAL_EXEC.
    auto seals = MUST(Core::System::fcntl(fd, F_GET_SEALS, static_cast<uintptr_t>(0)));
    auto required_seals = F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL;
    EXPECT_EQ(seals & required_seals, required_seals);
    EXPECT_EQ(seals & F_SEAL_WRITE, 0);
    EXPECT(MUST(Core::System::fcntl(fd, F_GETFD, static_cast<uintptr_t>(0))) & FD_CLOEXEC);

    auto metadata = MUST(Core::System::fstat(fd));
    EXPECT_EQ(metadata.st_nlink, 0u);
    EXPECT_EQ(metadata.st_mode & 0777, 0600u);
    auto size = metadata.st_size;
    auto description_offset = sizeof(Core::CrashReportData::ReportHeader) + Core::CrashReportData::maximum_frames * sizeof(Core::CrashReportData::ReportFrame);
    auto module_files_size = sizeof(u64) + Core::CrashReportData::maximum_module_files * sizeof(Core::CrashReportData::ModuleFile);
    EXPECT_EQ(size, static_cast<off_t>(description_offset + sizeof(u32) + 16 * KiB + sizeof(Core::CrashReportData::SignalContext) + module_files_size));

    auto shrink_result = ftruncate(fd, 0);
    auto shrink_error = errno;
    EXPECT_EQ(shrink_result, -1);
    EXPECT_EQ(shrink_error, EPERM);
    auto grow_result = ftruncate(fd, size + 1);
    auto grow_error = errno;
    EXPECT_EQ(grow_result, -1);
    EXPECT_EQ(grow_error, EPERM);

    Core::CrashReportData::ReportHeader header;
    EXPECT_EQ(pwrite(fd, &header, sizeof(header), 0), static_cast<ssize_t>(sizeof(header)));
    Core::CrashReportData::ReportHeader recorded;
    EXPECT_EQ(pread(fd, &recorded, sizeof(recorded), 0), static_cast<ssize_t>(sizeof(recorded)));
    EXPECT_EQ(recorded.magic, header.magic);

    auto description = WebView::CrashReport::describe_current_build(WebView::ProcessType::WebContent);
    MUST(report->record_build_description(description));
    u32 recorded_length = 0;
    EXPECT_EQ(pread(fd, &recorded_length, sizeof(recorded_length), description_offset), static_cast<ssize_t>(sizeof(recorded_length)));
    EXPECT_EQ(recorded_length, description.length());
    auto recorded_description = MUST(ByteBuffer::create_uninitialized(recorded_length));
    EXPECT_EQ(pread(fd, recorded_description.data(), recorded_length, description_offset + sizeof(recorded_length)), static_cast<ssize_t>(recorded_length));
    EXPECT_EQ(StringView { recorded_description.bytes() }, description.view());
}
#endif

static ByteString test_directory()
{
    return ByteString::formatted("{}/test-crash-report-{}", Core::StandardPaths::tempfile_directory(), getpid());
}

static Vector<ByteString> report_paths()
{
    Vector<ByteString> paths;
    Core::DirIterator iterator(test_directory(), Core::DirIterator::SkipDots);
    while (iterator.has_next())
        paths.append(iterator.next_full_path());
    return paths;
}

static void cleanup()
{
    if (FileSystem::exists(test_directory()))
        MUST(FileSystem::remove(test_directory(), FileSystem::RecursionMode::Allowed));
}

enum class CrashThread {
    Main,
    Worker,
};

static int crash_child(WebView::CrashReport& report, int signal, CrashThread thread = CrashThread::Main)
{
    return crash_child_running(report, [&] {
        if (thread == CrashThread::Worker) {
            auto crash_worker = [](void* argument) -> void* {
                raise(*static_cast<int*>(argument));
                return nullptr;
            };
            pthread_t worker;
            VERIFY(pthread_create(&worker, nullptr, crash_worker, &signal) == 0);
            VERIFY(pthread_join(worker, nullptr) == 0);
        } else {
            raise(signal);
        }
    });
}

#if defined(TEST_CRASH_REPORT_LATE_LIBRARY)
TEST_CASE(unresolved_frames_do_not_skip_stack_search)
{
    for (size_t frame_count : { 3uz, Core::CrashReportData::maximum_frames }) {
        auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::Compositor));
        auto status = crash_child_running(*report, [&] {
            auto* library = dlopen(TEST_CRASH_REPORT_LATE_LIBRARY, RTLD_NOW | RTLD_LOCAL);
            VERIFY(library);
            auto crash = reinterpret_cast<void (*)(size_t)>(dlsym(library, "crash_with_unresolved_frames"));
            VERIFY(crash);
            crash(frame_count);
        });
        EXPECT(WIFSIGNALED(status));
        EXPECT_EQ(WTERMSIG(status), SIGILL);
        Core::CrashReportData::ReportHeader header;
        EXPECT_EQ(pread(report->fd(), &header, sizeof(header), 0), static_cast<ssize_t>(sizeof(header)));
        EXPECT(header.frame_count >= frame_count);
        EXPECT(header.frame_count <= Core::CrashReportData::maximum_frames);
        bool has_binary_identity = false;
        for (size_t i = 0; i < header.frame_count; ++i) {
            Core::CrashReportData::ReportFrame frame;
            EXPECT_EQ(pread(report->fd(), &frame, sizeof(frame), sizeof(header) + i * sizeof(frame)), static_cast<ssize_t>(sizeof(frame)));
            if (i < min(frame_count, Core::CrashReportData::maximum_frames - 1))
                EXPECT_EQ(frame.binary.size, 0u);
            has_binary_identity |= frame.binary.size != 0;
        }
        EXPECT(has_binary_identity);
    }
}

TEST_CASE(refreshed_images_resolve_frames_in_late_loaded_libraries)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::Compositor));
    auto status = crash_child_running(*report, [&] {
        auto* library = dlopen(TEST_CRASH_REPORT_LATE_LIBRARY, RTLD_NOW | RTLD_LOCAL);
        VERIFY(library);
        auto crash = reinterpret_cast<void (*)(size_t)>(dlsym(library, "crash_with_unresolved_frames"));
        VERIFY(crash);
        Core::CrashHandler::refresh_loaded_images();
        crash(3);
    });
    EXPECT(WIFSIGNALED(status));
    EXPECT_EQ(WTERMSIG(status), SIGILL);
    Core::CrashReportData::ReportHeader header;
    EXPECT_EQ(pread(report->fd(), &header, sizeof(header), 0), static_cast<ssize_t>(sizeof(header)));
    EXPECT(header.frame_count >= 1u);
    Core::CrashReportData::ReportFrame frame;
    EXPECT_EQ(pread(report->fd(), &frame, sizeof(frame), sizeof(header)), static_cast<ssize_t>(sizeof(frame)));
    EXPECT_NE(frame.binary.size, 0u);
}
#endif

#if defined(AK_OS_LINUX)
static StringView modules_section(StringView text)
{
    constexpr auto heading = "\nModules (binary build ID, file name):\n"sv;
    auto start = text.find(heading);
    if (!start.has_value())
        return {};
    auto modules = text.substring_view(start.value() + heading.length());
    return modules.substring_view(0, modules.find("\n\n"sv).value_or(modules.length()) + 1);
}

TEST_CASE(reports_name_the_files_of_the_binaries_of_their_frames)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    auto status = crash_child(*report, SIGSEGV);
    auto text = saved_report_text(*report, status).release_value();
    SavedReport diagnostics { text };
    auto modules = modules_section(text);
    auto executable_name = LexicalPath::basename(MUST(Core::System::current_executable_path()));
    EXPECT(modules.contains(ByteString::formatted("{} {}\n", diagnostics.header("Executable build ID"sv), executable_name)));
    EXPECT(!modules.contains('/'));
}

#    if defined(TEST_CRASH_REPORT_LATE_LIBRARY)
TEST_CASE(reports_name_the_files_of_libraries_the_browser_has_not_loaded)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::VideoDecoderServer));
    auto status = crash_child_running(*report, [&] {
        auto* library = dlopen(TEST_CRASH_REPORT_LATE_LIBRARY, RTLD_NOW | RTLD_LOCAL);
        VERIFY(library);
        auto crash = reinterpret_cast<void (*)(size_t)>(dlsym(library, "crash_with_unresolved_frames"));
        VERIFY(crash);
        Core::CrashHandler::refresh_loaded_images();
        crash(3);
    });
    auto text = saved_report_text(*report, status).release_value();
    auto program_counter = SavedReport { text }.header("Program counter"sv);
    auto binary = program_counter.substring_view(0, program_counter.find(' ').value_or(0));
    EXPECT(!binary.is_empty());
    auto library_name = LexicalPath::basename(TEST_CRASH_REPORT_LATE_LIBRARY);
    EXPECT(modules_section(text).contains(ByteString::formatted("{} {}\n", binary, library_name)));
    EXPECT(program_counter.contains(" crash_with_unresolved_frames + 0x"sv));
}

TEST_CASE(symbolizer_names_frames_only_from_regular_files_with_their_build_id)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::VideoDecoderServer));
    auto status = crash_child_running(*report, [&] {
        auto* library = dlopen(TEST_CRASH_REPORT_LATE_LIBRARY, RTLD_NOW | RTLD_LOCAL);
        VERIFY(library);
        auto crash = reinterpret_cast<void (*)(size_t)>(dlsym(library, "crash_with_unresolved_frames"));
        VERIFY(crash);
        Core::CrashHandler::refresh_loaded_images();
        crash(3);
    });
    EXPECT(WIFSIGNALED(status));
    Core::CrashReportData::SignalContext context;
    VERIFY(pread(report->fd(), &context, sizeof(context), Core::CrashReportData::signal_context_offset) == sizeof(context));
    auto binary = context.program_counter.binary;
    auto address = context.program_counter.address;
    EXPECT_NE(binary.size, 0u);
    auto other_binary = binary;
    other_binary.bytes[0] ^= 0xff;

    auto library = StringView { TEST_CRASH_REPORT_LATE_LIBRARY, strlen(TEST_CRASH_REPORT_LATE_LIBRARY) };
    Test::TemporaryDirectory temporary_directory { "crash-symbolizer"sv };
    auto directory = temporary_directory.path().string();
    auto fifo = LexicalPath::join(directory, "fifo"sv).string();
    VERIFY(mkfifo(fifo.characters(), 0600) == 0);
    auto link = LexicalPath::join(directory, "link"sv).string();
    MUST(Core::System::symlink(library, link));

    auto requests = to_array<WebView::CrashSymbolizerRequest>({
        { library, binary, address },
        { link.view(), binary, address },
        { library, other_binary, address },
        { fifo.view(), binary, address },
        { "/dev/zero"sv, binary, address },
        { directory.view(), binary, address },
        { "/nonexistent/library.so"sv, binary, address },
    });
    auto started_at = MonotonicTime::now();
    auto names = WebView::name_frames_with_symbolizer(requests);
    EXPECT(MonotonicTime::now() - started_at < WebView::crash_symbolizer_timeout);
    EXPECT_EQ(names.size(), requests.size());
    EXPECT(names[0].value_or({}).starts_with("crash_with_unresolved_frames + 0x"sv));
    EXPECT_EQ(names[1], names[0]);
    for (size_t i = 2; i < names.size(); ++i)
        EXPECT(!names[i].has_value());
}
#    endif

TEST_CASE(build_id_notes_larger_than_their_section_are_refused)
{
    struct [[gnu::packed]] {
        ElfW(Nhdr) header;
        Array<char, 4> name;
        Array<u8, 4> description;
    } note { { 4, 0xffffffff, NT_GNU_BUILD_ID }, { 'G', 'N', 'U', '\0' }, { 1, 2, 3, 4 } };
    Core::CrashReportData::BinaryID binary;
    EXPECT(!Core::CrashReportData::read_build_id_from_notes(reinterpret_cast<u8 const*>(&note), sizeof(note), binary));
    note.header.n_descsz = 4;
    EXPECT(Core::CrashReportData::read_build_id_from_notes(reinterpret_cast<u8 const*>(&note), sizeof(note), binary));
    EXPECT_EQ(binary.size, 4u);
}

TEST_CASE(module_file_names_that_could_hold_more_than_a_name_are_left_out)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    Core::CrashReportData::ReportHeader header;
    header.signal = SIGSEGV;
    header.frame_count = 5;
    VERIFY(pwrite(report->fd(), &header, sizeof(header), 0) == sizeof(header));

    auto long_path = ByteString::formatted("/lib/{}", ByteString::repeated('a', 200));
    auto paths = to_array<StringView>({ "/lib/libplain.so.1"sv, "/lib/lib\x01control.so"sv, "/lib/back\\slash.so"sv, "/lib/"sv, long_path, "/lib/libunused.so"sv });
    Vector<Core::CrashReportData::ModuleFile> module_files;
    for (u8 i = 0; i < paths.size(); ++i) {
        Core::CrashReportData::ModuleFile module_file;
        module_file.binary.size = 1;
        module_file.binary.bytes[0] = i + 1;
        VERIFY(paths[i].copy_characters_to_buffer(module_file.path.data(), module_file.path.size()));
        module_files.append(module_file);
        if (i >= header.frame_count)
            continue;
        Core::CrashReportData::ReportFrame frame;
        frame.binary = module_file.binary;
        VERIFY(pwrite(report->fd(), &frame, sizeof(frame), sizeof(header) + i * sizeof(frame)) == sizeof(frame));
    }
    u64 count = module_files.size();
    VERIFY(pwrite(report->fd(), module_files.data(), count * sizeof(module_files[0]), Core::CrashReportData::module_files_offset) == static_cast<ssize_t>(count * sizeof(module_files[0])));
    VERIFY(pwrite(report->fd(), &count, sizeof(count), Core::CrashReportData::module_file_count_offset) == sizeof(count));

    auto text = saved_report_text(*report, SIGSEGV).release_value();
    auto modules = modules_section(text);
    EXPECT_EQ(modules, "01 libplain.so.1\n02 unavailable\n03 unavailable\n04 unavailable\n05 unavailable\n"sv);
}
#endif

TEST_CASE(capture_native_crash_without_personal_data)
{
    cleanup();
    ScopeGuard guard = cleanup;
    for (int signal : { SIGSEGV, SIGBUS, SIGILL, SIGABRT, SIGFPE, SIGTRAP }) {
        auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
        auto status = crash_child(*report, signal);
        EXPECT(WIFSIGNALED(status));
        EXPECT_EQ(WTERMSIG(status), signal);
        MUST(report->save(status, test_directory()));
    }
    auto paths = report_paths();
    EXPECT_EQ(paths.size(), 6u);
    for (auto const& path : paths) {
        auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
        auto contents = MUST(file->read_until_eof());
        StringView text { contents };
        EXPECT(text.contains("\nCrashed at: 20"sv));
        EXPECT(text.contains("Captured signal:"sv));
        EXPECT(text.contains("Program counter: "sv));
        EXPECT(text.contains("Executable build ID:"sv));
        EXPECT(text.contains("#0 "sv));
        EXPECT(text.contains("#1 "sv));
        EXPECT(text.contains(" + 0x"sv));
        EXPECT(!text.contains(Core::StandardPaths::home_directory()));
        EXPECT(!text.contains(test_directory()));
        EXPECT(!text.contains("/Users/"sv));
        EXPECT(!text.contains("/home/"sv));
        EXPECT_EQ(MUST(file->stat()).st_mode & 0777u, 0400u);
    }
    EXPECT_EQ(MUST(Core::System::stat(test_directory())).st_mode & 0777u, 0700u);
}

#if ARCH(AARCH64) || ARCH(X86_64)
static SavedReport report_for_fault(int signal, FlatPtr fault_address, FlatPtr pc, FlatPtr return_address, FlatPtr frame_pointer = 0)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    auto status = crash_child_running(*report, [&] {
        siginfo_t info {};
        info.si_signo = signal;
        info.si_code = signal == SIGSEGV ? static_cast<int>(SEGV_MAPERR) : static_cast<int>(BUS_ADRERR);
        info.si_addr = reinterpret_cast<void*>(fault_address);
        ucontext_t context {};
#    if defined(AK_OS_MACOS)
        _STRUCT_MCONTEXT machine_context {};
        context.uc_mcontext = &machine_context;
#        if ARCH(AARCH64)
        machine_context.__ss.__pc = pc;
        machine_context.__ss.__fp = frame_pointer;
        machine_context.__ss.__lr = return_address;
#        else
        machine_context.__ss.__rip = pc;
        machine_context.__ss.__rbp = frame_pointer;
        machine_context.__ss.__rsp = return_address ? reinterpret_cast<FlatPtr>(&return_address) : 1;
#        endif
#    elif ARCH(AARCH64)
        context.uc_mcontext.pc = pc;
        context.uc_mcontext.regs[29] = frame_pointer;
        context.uc_mcontext.regs[30] = return_address;
#    else
        context.uc_mcontext.gregs[REG_RIP] = pc;
        context.uc_mcontext.gregs[REG_RBP] = frame_pointer;
        context.uc_mcontext.gregs[REG_RSP] = return_address ? reinterpret_cast<FlatPtr>(&return_address) : 1;
#    endif
        Core::CrashHandler::handle_fatal_signal(signal, &info, &context);
    });
    EXPECT(WIFSIGNALED(status));
    EXPECT_EQ(WTERMSIG(status), signal);
    return { saved_report_text(*report, status).release_value() };
}

static ByteString reported_return_address(SavedReport const& diagnostics)
{
#    if ARCH(X86_64)
    EXPECT(diagnostics.header("Return address"sv).is_empty());
    return diagnostics.header("Return address candidate"sv);
#    else
    EXPECT(diagnostics.header("Return address candidate"sv).is_empty());
    return diagnostics.header("Return address"sv);
#    endif
}

TEST_CASE(fault_location_survives_a_missing_frame_chain)
{
    auto diagnostics = report_for_fault(SIGSEGV, 0x1234, reinterpret_cast<FlatPtr>(&crash_child), reinterpret_cast<FlatPtr>(&test_directory));
    EXPECT_EQ(diagnostics.header("Fault address"sv), "0x1234"sv);
    auto binary = diagnostics.header("Executable build ID"sv);
    EXPECT(!binary.is_empty());
    auto pc = diagnostics.header("Program counter"sv);
    auto caller = reported_return_address(diagnostics);
    auto prefix = ByteString::formatted("{} 0x", binary);
    EXPECT(pc.starts_with(prefix));
    EXPECT(caller.starts_with(prefix));
    EXPECT_NE(pc, caller);
    EXPECT(diagnostics.stack().contains(ByteString::formatted("\n#0 {}", pc)));
    EXPECT_EQ(diagnostics.header("Termination signal"sv), "SIGSEGV"sv);
}

TEST_CASE(fault_location_with_a_frame_chain)
{
    auto pc = reinterpret_cast<FlatPtr>(&crash_child);
    auto return_address = reinterpret_cast<FlatPtr>(&cleanup);
    auto callback = reinterpret_cast<FlatPtr>(&test_directory);
    FlatPtr frames[4] { reinterpret_cast<FlatPtr>(&frames[2]), return_address, 0, 0 };
    auto diagnostics = report_for_fault(SIGSEGV, 0, pc, callback, reinterpret_cast<FlatPtr>(frames));
    EXPECT(diagnostics.stack().contains("\n#1 "sv));
    auto caller = reported_return_address(diagnostics);
    EXPECT(caller.starts_with(ByteString::formatted("{} 0x", diagnostics.header("Executable build ID"sv))));
    auto reference = report_for_fault(SIGSEGV, 0, return_address, callback);
#    if ARCH(X86_64)
    EXPECT_EQ(caller, reference.header("Program counter"sv));
#    else
    EXPECT_EQ(caller, reference.header("Return address"sv));
#    endif
}

TEST_CASE(fault_location_preserves_null_and_omits_unknown_return_addresses)
{
    for (FlatPtr address : { 0u, 0x12345678u }) {
        auto diagnostics = report_for_fault(SIGBUS, 0, 0, address);
        EXPECT_EQ(diagnostics.header("Fault address"sv), "0x0"sv);
        EXPECT_EQ(diagnostics.header("Program counter"sv), "unavailable"sv);
        EXPECT_EQ(diagnostics.header("Return address"sv), "unavailable"sv);
        EXPECT(diagnostics.header("Return address candidate"sv).is_empty());
        EXPECT(!diagnostics.stack().contains("0x12345678"sv));
    }
}
#endif

TEST_CASE(saved_report_labels_a_stack_word_as_a_candidate)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    Core::CrashReportData::ReportHeader header;
    header.signal = SIGSEGV;
    Core::CrashReportData::SignalContext context;
    context.return_address.binary.size = 1;
    context.return_address.binary.bytes[0] = 0x42;
    context.return_address.address = 0x1234;
    context.return_address_is_candidate = 1;
    VERIFY(pwrite(report->fd(), &header, sizeof(header), 0) == sizeof(header));
    VERIFY(pwrite(report->fd(), &context, sizeof(context), Core::CrashReportData::signal_context_offset) == sizeof(context));
    SavedReport diagnostics { saved_report_text(*report, SIGSEGV).release_value() };
    EXPECT_EQ(diagnostics.header("Return address candidate"sv), "42 0x1234"sv);
    EXPECT(diagnostics.header("Return address"sv).is_empty());
}

TEST_CASE(worker_crash_preserves_signal_termination)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    auto status = crash_child(*report, SIGABRT, CrashThread::Worker);
    EXPECT(WIFSIGNALED(status));
    EXPECT_EQ(WTERMSIG(status), SIGABRT);
}

TEST_CASE(normal_exit_does_not_create_a_report)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    EXPECT(!saved_report_text(*report, 0).has_value());
}

TEST_CASE(intentional_termination_does_not_create_a_report)
{
    for (int signal : { SIGTERM, SIGKILL }) {
        auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
        auto status = crash_child(*report, signal);
        EXPECT(WIFSIGNALED(status));
        EXPECT_EQ(WTERMSIG(status), signal);
        EXPECT(!saved_report_text(*report, status).has_value());
    }
}

TEST_CASE(exit_with_code_1_without_an_error_from_main_does_not_create_a_report)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    auto status = crash_child_running(*report, [] { _exit(1); });
    EXPECT(WIFEXITED(status));
    EXPECT_EQ(WEXITSTATUS(status), 1);
    EXPECT(!saved_report_text(*report, status).has_value());
}

TEST_CASE(missing_or_malformed_capture_produces_a_minimal_report)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    constexpr auto private_text = "https://private.example/secret user@example.com /Users/private"sv;
    VERIFY(pwrite(report->fd(), private_text.characters_without_null_termination(), private_text.length(), 0) == static_cast<ssize_t>(private_text.length()));
    auto text = saved_report_text(*report, SIGSEGV).release_value();
    EXPECT(text.contains("Termination signal: SIGSEGV\nTermination signal number: 11\n"sv));
    EXPECT(text.contains("Unavailable:"sv));
    EXPECT(!text.contains(private_text));
}

TEST_CASE(helper_reports_carry_the_platform_features_they_were_launched_with)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::Compositor));
    constexpr auto description = "Platform features: [{\"id\":\"gpu_painting\",\"state\":\"Enabled\"}]\nGPU device: NVIDIA GeForce RTX 3090 (10de:2204)\nPlatform facts: {\"gpu\":{\"vendor_id\":4318}}\n"sv;
    report->set_platform_features_description(description);
    EXPECT(saved_report_text(*report, SIGSEGV).release_value().contains(description));
}

TEST_CASE(compositor_crashes_identify_the_devices_that_did_the_work)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::Compositor));
    report->set_platform_features_description("GPU device: Probed GPU (1234:5678)\n"sv);
    auto status = crash_child_running(*report, [] {
        Core::CrashHandler::record_vulkan_device("Painting GPU (8086:1234)"sv);
        Core::CrashHandler::record_webgl_device("226:128"sv, "ANGLE\nRenderer"sv);
        raise(SIGABRT);
    });
    auto text = saved_report_text(*report, status).release_value();
    EXPECT(text.contains("GPU device: Probed GPU (1234:5678)\n"sv));
    EXPECT(text.contains("Compositor Vulkan device: Painting GPU (8086:1234)\n"sv));
    EXPECT(text.contains("WebGL EGL render node: 226:128\n"sv));
    EXPECT(text.contains("WebGL GL_RENDERER: ANGLE?Renderer\n"sv));
}

TEST_CASE(a_compositor_without_webgl_does_not_report_a_renderer)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::Compositor));
    auto status = crash_child_running(*report, [] {
        Core::CrashHandler::record_vulkan_device("Painting GPU"sv);
        raise(SIGABRT);
    });
    auto text = saved_report_text(*report, status).release_value();
    EXPECT(text.contains("Compositor Vulkan device: Painting GPU\n"sv));
    EXPECT(!text.contains("WebGL"sv));
}

TEST_CASE(reports_of_processes_without_platform_features_say_so)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    EXPECT(saved_report_text(*report, SIGSEGV).release_value().contains("\nPlatform features: []\n"sv));
}

TEST_CASE(reports_say_what_kind_of_system_crashed)
{
    auto system = WebView::describe_system_for_report();
    EXPECT(system.contains("Install method: "sv));

    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    EXPECT(saved_report_text(*report, SIGSEGV).release_value().contains(system));

    // A browser records the same before it can crash, for the launch that formats its report.
    EXPECT(WebView::CrashReport::describe_current_build(WebView::ProcessType::Browser).contains(system));
}

TEST_CASE(invalid_frame_lengths_are_ignored)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    Core::CrashReportData::ReportHeader header;
    header.frame_count = 1;
    header.signal = SIGSEGV;
    header.executable.size = 0xffffffff;
    header.assertion.kind = Core::CrashReportData::FailureKind::Verification;
    header.assertion.length = 0xffffffff;
    Core::CrashReportData::ReportFrame frame;
    frame.binary.size = 0xffffffff;
    Core::CrashReportData::SignalContext context;
    context.program_counter.binary.size = 0xffffffff;
    context.return_address.binary.size = 0xffffffff;
    VERIFY(pwrite(report->fd(), &context, sizeof(context), Core::CrashReportData::signal_context_offset) == sizeof(context));
    VERIFY(pwrite(report->fd(), &header, sizeof(header), 0) == sizeof(header));
    VERIFY(pwrite(report->fd(), &frame, sizeof(frame), sizeof(header)) == sizeof(frame));
    auto text = saved_report_text(*report, SIGSEGV).release_value();
    EXPECT(text.contains("#0 unavailable"sv));
    EXPECT(text.contains("Program counter: unavailable\n"sv));
    EXPECT(text.contains("Return address: unavailable\n"sv));
    EXPECT(!text.contains("Verification failed:"sv));
}

TEST_CASE(frames_beyond_the_captured_count_are_ignored)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    Core::CrashReportData::ReportHeader header;
    header.frame_count = 1;
    Core::CrashReportData::ReportFrame frame;
    VERIFY(pwrite(report->fd(), &header, sizeof(header), 0) == sizeof(header));
    VERIFY(pwrite(report->fd(), &frame, sizeof(frame), sizeof(header)) == sizeof(frame));
    VERIFY(pwrite(report->fd(), &frame, sizeof(frame), sizeof(header) + sizeof(frame)) == sizeof(frame));
    auto text = saved_report_text(*report, SIGSEGV).release_value();
    EXPECT(text.contains("#0 unavailable"sv));
    EXPECT(!text.contains("#1"sv));
}

[[gnu::noinline]] static int exhaust_stack(size_t depth)
{
    if (depth == NumericLimits<size_t>::max())
        return 0;
    u8 volatile buffer[4096];
    buffer[depth % sizeof(buffer)] = static_cast<u8>(depth);
    auto result = exhaust_stack(depth + 1);
    return result + buffer[depth % sizeof(buffer)];
}

TEST_CASE(main_thread_stack_overflow)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    auto status = crash_child_running(*report, [] { _exit(exhaust_stack(0)); });
    EXPECT(WIFSIGNALED(status));
    auto text = saved_report_text(*report, status).release_value();
    EXPECT(text.contains("Captured signal:"sv));
    EXPECT(text.contains("#0 "sv));
}

// Where the platform's code keeps its frame record at the frame pointer.
#if ARCH(AARCH64) || ARCH(X86_64)
static void* volatile s_frame_of_crash;

[[gnu::noinline]] static size_t crash()
{
    // Taking the address of its frame gives the function a frame record.
    s_frame_of_crash = __builtin_frame_address(0);
    __builtin_trap();
}

// Crashes in a callee after making its own frame record lead to the outermost caller, which has no frame pointer. It
// adds to what its callee returns, so that the call is no tail call.
[[gnu::noinline]] static size_t crash_below_the_outermost_caller()
{
    auto* frame_record = static_cast<FlatPtr volatile*>(__builtin_frame_address(0));
    frame_record[0] = 0;
    frame_record[1] = reinterpret_cast<FlatPtr>(&crash) + 4;
    return crash() + 1;
}

TEST_CASE(reports_leave_out_the_outermost_caller)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    auto status = crash_child_running(*report, [] { crash_below_the_outermost_caller(); });
    EXPECT(WIFSIGNALED(status));

    // With two frames, the handler of Linux does not search the stack for more.
    Core::CrashReportData::ReportHeader header;
    EXPECT_EQ(pread(report->fd(), &header, sizeof(header), 0), static_cast<ssize_t>(sizeof(header)));
    EXPECT_EQ(header.frame_count, 2u);
}
#endif

TEST_CASE(helper_process_names)
{
    cleanup();
    ScopeGuard guard = cleanup;
    for (auto type : { WebView::ProcessType::WebContent, WebView::ProcessType::RequestServer, WebView::ProcessType::ImageDecoder, WebView::ProcessType::MediaServer, WebView::ProcessType::Compositor }) {
        auto report = MUST(WebView::CrashReport::create(type));
        MUST(report->save(SIGSEGV, test_directory()));
    }
    auto paths = report_paths();
    EXPECT_EQ(paths.size(), 5u);
    for (auto const& path : paths) {
        auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
        auto contents = MUST(file->read_until_eof());
        auto basename = LexicalPath::basename(path);
        // NB: A name is the timestamp, a dash, the process name, a dash, six characters and the extension.
        auto name = basename.substring_view(21, basename.length() - 21 - 11);
        EXPECT(StringView { contents }.contains(ByteString::formatted("Process: {}\n", name)));
    }
}

static ByteString assertion_report(AK::AssertionFailureKind kind, char const* message, ByteString* terminal_output = nullptr)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    int stderr_pipe[2];
    if (terminal_output)
        VERIFY(pipe(stderr_pipe) == 0);
    auto pid = fork();
    VERIFY(pid >= 0);
    if (pid == 0) {
        if (terminal_output) {
            close(stderr_pipe[0]);
            VERIFY(dup2(stderr_pipe[1], STDERR_FILENO) == STDERR_FILENO);
            close(stderr_pipe[1]);
        }
        struct rlimit limit { 0, 0 };
        setrlimit(RLIMIT_CORE, &limit);
        MUST(Core::CrashHandler::initialize(report->fd()));
        if (kind == AK::AssertionFailureKind::Verification)
            ak_verification_failed(message);
        ak_assertion_failed(message);
    }
    if (terminal_output) {
        close(stderr_pipe[1]);
        auto terminal = MUST(Core::File::adopt_fd(stderr_pipe[0], Core::File::OpenMode::Read));
        auto contents = MUST(terminal->read_until_eof());
        *terminal_output = ByteString { StringView { contents } };
    }
    int status;
    VERIFY(waitpid(pid, &status, 0) == pid);
    EXPECT(WIFSIGNALED(status));
    return saved_report_text(*report, status).release_value();
}

TEST_CASE(assertion_text_and_source_location)
{
    ByteString terminal;
    auto text = assertion_report(AK::AssertionFailureKind::Verification, "value != 0 at " __FILE__ ":123", &terminal);
    EXPECT(text.contains("Verification failed: value != 0 at Tests/LibWebView/TestCrashReport.cpp:123\n"sv));
    EXPECT(text.contains("Captured signal:"sv));
    EXPECT(!text.contains("Fault address:"sv));
    EXPECT(text.contains("Program counter: "sv));
    EXPECT(text.contains("Return address: "sv) || text.contains("Return address candidate: "sv));
    EXPECT(text.contains("#0 "sv));
    EXPECT(!text.contains(Core::StandardPaths::home_directory()));
#if defined(TEST_HAS_CPPTRACE)
    EXPECT(text.contains("assertion_report"sv));
    EXPECT_EQ(text.count("(inlined)"sv), terminal.count("(inlined)"sv));
    EXPECT_EQ(text.count("\n#"sv), terminal.count("\n#"sv));
    auto stack = text.substring_view(text.find("Native stack"sv).value());
    EXPECT(stack.contains(" at Tests/LibWebView/TestCrashReport.cpp:"sv));
    EXPECT(!stack.contains("ak_trap"sv));
#endif
}

TEST_CASE(error_returned_from_main)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    auto status = crash_child_running(*report, [] {
        AK::report_main_returned_error("landlock_restrict_self: Operation not permitted at startup (errno=1)");
        _exit(1);
    });
    EXPECT(WIFEXITED(status));
    auto text = saved_report_text(*report, status).release_value();
    EXPECT(text.contains("Exit code: 1\n"sv));
    EXPECT(text.contains("Main returned error: landlock_restrict_self: Operation not permitted at startup (errno=1)\n"sv));
}

TEST_CASE(error_reported_from_rust_as_returned_from_main)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::VideoDecoderServer));
    auto status = crash_child_running(*report, [] {
        // Rust passes text that is not null-terminated.
        auto message = "The client misbehaved: a note the server refuses, and more"sv;
        ladybird_report_main_returned_error(reinterpret_cast<u8 const*>(message.characters_without_null_termination()), message.find(',').value());
        _exit(1);
    });
    EXPECT(WIFEXITED(status));
    auto text = saved_report_text(*report, status).release_value();
    EXPECT(text.contains("Exit code: 1\n"sv));
    EXPECT(text.contains("Main returned error: The client misbehaved: a note the server refuses\n"sv));
}

TEST_CASE(error_a_must_got)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    auto status = crash_child_running(*report, [] {
        MUST(ErrorOr<void> { Error::from_syscall("pthread_create"sv, EAGAIN) });
    });
    EXPECT(WIFSIGNALED(status));
    auto text = saved_report_text(*report, status).release_value();
    auto expected = ByteString::formatted("Unexpected error: pthread_create: {} (errno={}) at Tests/LibWebView/TestCrashReport.cpp:", strerror(EAGAIN), EAGAIN);
    EXPECT(text.contains(expected));
}

TEST_CASE(error_a_must_got_leaves_out_text_that_can_hold_user_data)
{
    auto check = [](auto crash) {
        auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
        auto status = crash_child_running(*report, move(crash));
        EXPECT(WIFSIGNALED(status));
        auto text = saved_report_text(*report, status).release_value();
        EXPECT(text.contains("Unexpected error: (error not shown) at Tests/LibWebView/TestCrashReport.cpp:"sv));
        EXPECT(!text.contains("typed this"sv));
    };
    check([] {
        static ByteString const path { "/Users/someone/typed this"sv };
        MUST(ErrorOr<void> { Error::from_string_view(path.view()) });
    });
    check([] {
        MUST((ErrorOr<void, ByteString> { ByteString { "/Users/someone/typed this"sv } }));
    });
}

TEST_CASE(error_returned_from_main_with_detail)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    auto status = crash_child_running(*report, [] {
        Core::CrashHandler::set_main_error_detail("other threads: data-loop.0"sv);
        AK::report_main_returned_error("The file system must be restricted before the process starts a second thread");
        _exit(1);
    });
    EXPECT(WIFEXITED(status));
    auto text = saved_report_text(*report, status).release_value();
    EXPECT(text.contains("Main returned error: The file system must be restricted before the process starts a second thread (other threads: data-loop.0)\n"sv));
}

TEST_CASE(error_returned_from_main_with_detail_too_long_to_report_whole)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    auto status = crash_child_running(*report, [] {
        static char message[2100];
        memset(message, 'x', sizeof(message) - 1);
        Core::CrashHandler::set_main_error_detail("other threads: data-loop.0"sv);
        AK::report_main_returned_error(message);
        _exit(1);
    });
    EXPECT(WIFEXITED(status));
    auto text = saved_report_text(*report, status).release_value();
    EXPECT(text.contains(" [truncated]\n"sv));
}

static void report_sandbox_violation(int, siginfo_t* info, void* context)
{
    Core::CrashHandler::handle_sandbox_violation(info, context, "disallowed syscall fcntl (72), args [0x5, 0x406]");
}

TEST_CASE(sandbox_violations_name_the_refused_call)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    auto status = crash_child_running(*report, [] {
        struct sigaction action {};
        action.sa_sigaction = report_sandbox_violation;
        action.sa_flags = SA_SIGINFO;
        sigemptyset(&action.sa_mask);
        sigaction(SIGSYS, &action, nullptr);
        raise(SIGSYS);
    });
    EXPECT(WIFSIGNALED(status));
    EXPECT_EQ(WTERMSIG(status), SIGSYS);
    auto text = saved_report_text(*report, status).release_value();
    EXPECT(text.contains("Sandbox violation: disallowed syscall fcntl (72), args [0x5, 0x406]\n"sv));
    EXPECT(text.contains("Captured signal: SIGSYS"sv));
}

TEST_CASE(assertion_locations_outside_the_checkout)
{
    auto text = assertion_report(AK::AssertionFailureKind::Assertion, "value != 0 at /Users/private/build/Assertion.cpp:42");
    EXPECT(text.contains("Assertion failed: value != 0 at Assertion.cpp:42\n"sv));
    EXPECT(!text.contains("/Users/private"sv));
}

TEST_CASE(resolved_backtrace_descriptions_are_private_and_bounded)
{
    EXPECT(Core::CrashReportData::sanitize_backtrace_symbol("bad\nsymbol"sv).is_empty());
    EXPECT(Core::CrashReportData::sanitize_backtrace_symbol("C:\\private\\file"sv).is_empty());
    Core::CrashReportData::ReportFrame frame;
    AK::AssertionBacktraceFrame resolved {
        0, "private_function"sv, "/home/private/checkout/Tests/Example.cpp"sv, 42, 7, true
    };
    Core::CrashReportData::describe_backtrace_frame(frame, resolved);
    EXPECT_EQ((StringView { frame.description.data(), frame.description_length }), "(inlined) private_function at Tests/Example.cpp:42:7"sv);

    frame = {};
    resolved.filename = "C:\\private\\checkout\\Tests\\Example.cpp"sv;
    Core::CrashReportData::describe_backtrace_frame(frame, resolved);
    EXPECT_EQ((StringView { frame.description.data(), frame.description_length }), "(inlined) private_function at Tests/Example.cpp:42:7"sv);

    frame = {};
    resolved.symbol = "generated</home/private/source.cpp>"sv;
    resolved.filename = "/home/private/external/Example.cpp"sv;
    resolved.is_inline = false;
    Core::CrashReportData::describe_backtrace_frame(frame, resolved);
    EXPECT_EQ((StringView { frame.description.data(), frame.description_length }), " at Example.cpp:42:7"sv);

    frame = {};
    auto long_symbol = ByteString::repeated('x', frame.description.size());
    resolved.symbol = long_symbol;
    Core::CrashReportData::describe_backtrace_frame(frame, resolved);
    EXPECT_EQ(frame.description_length, frame.description.size());
}

static ByteString truncated_verification_report(ByteString const& message)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    Core::CrashReportData::ReportHeader header;
    header.assertion = Core::CrashReportData::sanitize_assertion(AK::AssertionFailureKind::Verification, message.characters());
    VERIFY(pwrite(report->fd(), &header, sizeof(header), 0) == sizeof(header));
    return saved_report_text(*report, SIGILL).release_value();
}

TEST_CASE(long_assertion_text_is_bounded)
{
    auto limit = Core::CrashReportData::Assertion {}.message.size();
    auto text = truncated_verification_report(ByteString::repeated('x', limit + 1));
    EXPECT(text.contains(ByteString::formatted("Verification failed: {} [truncated]\n", ByteString::repeated('x', limit))));
}

TEST_CASE(oversized_assertion_location_is_omitted)
{
    auto message = ByteString::formatted("value != 0 at /Users/private/{}:42", ByteString::repeated('x', 8192));
    auto text = truncated_verification_report(message);
    EXPECT(text.contains("Verification failed: value != 0 at [location unavailable] [truncated]\n"sv));
    EXPECT(!text.contains("/Users/private"sv));
}
