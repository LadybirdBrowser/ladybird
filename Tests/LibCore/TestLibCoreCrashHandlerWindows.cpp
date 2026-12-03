/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/ByteString.h>
#include <AK/LexicalPath.h>
#include <AK/ScopeGuard.h>
#include <LibCore/CrashReportData.h>
#include <LibCore/File.h>
#include <LibCore/Process.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibTest/TestCase.h>
#include <fcntl.h>
#include <signal.h>

#include <AK/Windows.h>

using namespace Core::CrashReportData;

static constexpr u32 abort_exit_code = 3;
static constexpr u32 fast_fail_exit_code = 0xC0000409;

struct ChildCrash {
    u32 exit_code { 0 };
    FlatPtr crash_function_address { 0 };
    Optional<ReportHeader> header;
    Vector<ReportFrame> frames;
};

static ByteString child_path(StringView name)
{
    auto directory = LexicalPath::dirname(MUST(Core::System::current_executable_path()));
    return LexicalPath::join(directory, ByteString::formatted("{}.exe", name)).string();
}

static HANDLE create_record_file()
{
    wchar_t directory[MAX_PATH + 1];
    wchar_t path[MAX_PATH + 1];
    VERIFY(GetTempPathW(MAX_PATH + 1, directory));
    VERIFY(GetTempFileNameW(directory, L"lbc", 0, path));
    auto file = CreateFileW(path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        nullptr, CREATE_ALWAYS, FILE_ATTRIBUTE_TEMPORARY | FILE_FLAG_DELETE_ON_CLOSE, nullptr);
    VERIFY(file != INVALID_HANDLE_VALUE);
    return file;
}

static bool read_record(HANDLE file, void* data, size_t size, u64 offset)
{
    OVERLAPPED overlapped {};
    overlapped.Offset = static_cast<DWORD>(offset);
    overlapped.OffsetHigh = static_cast<DWORD>(offset >> 32);
    DWORD read = 0;
    return ReadFile(file, data, static_cast<DWORD>(size), &read, &overlapped) && read == size;
}

static ChildCrash run_child(StringView mode, StringView child = "TestLibCoreCrashHandlerChild"sv)
{
    auto* record = create_record_file();
    ScopeGuard close_record = [&] { CloseHandle(record); };
    auto record_fd = to_fd(record);

    auto output_pipe = MUST(Core::System::pipe2(O_CLOEXEC));
    Vector<ByteString> arguments { ByteString::number(record_fd), ByteString { mode } };
    Core::ProcessSpawnOptions options {
        .executable = child_path(child),
        .arguments = arguments,
        .file_actions = {
            Core::FileAction::DupFd { .write_fd = record_fd, .fd = record_fd },
            Core::FileAction::DupFd { .write_fd = to_fd(output_pipe[1].native()), .fd = STDOUT_FILENO },
            Core::FileAction::OpenFile { .path = "NUL", .mode = Core::File::OpenMode::Write, .fd = STDERR_FILENO },
        },
    };
    auto process = MUST(Core::Process::spawn(options));
    output_pipe[1].close();
    auto output_file = MUST(Core::File::adopt_handle(move(output_pipe[0]), Core::File::OpenMode::Read));
    auto output = MUST(output_file->read_until_eof());

    ChildCrash crash;
    crash.exit_code = static_cast<u32>(MUST(process.wait_for_termination()));
    crash.crash_function_address = StringView { output.bytes() }.to_number<FlatPtr>(TrimWhitespace::Yes).value_or(0);

    ReportHeader header;
    if (!read_record(record, &header, sizeof(header), 0) || header.magic != report_magic)
        return crash;
    for (u32 i = 0; i < min(header.frame_count, static_cast<u32>(maximum_frames)); ++i) {
        ReportFrame frame;
        if (!read_record(record, &frame, sizeof(frame), sizeof(header) + i * sizeof(frame)))
            break;
        crash.frames.append(frame);
    }
    crash.header = header;
    return crash;
}

static bool is_same_binary(BinaryID const& a, BinaryID const& b)
{
    return a.size != 0 && a.size == b.size && a.bytes == b.bytes;
}

static bool is_in_executable(ChildCrash const& crash, ReportFrame const& frame)
{
    return is_same_binary(frame.binary, crash.header->executable);
}

static void expect_frame_in_crash_function(ChildCrash const& crash, size_t index)
{
    EXPECT(crash.frames.size() > index);
    if (crash.frames.size() <= index)
        return;
    auto const& frame = crash.frames[index];
    EXPECT(is_in_executable(crash, frame));
    EXPECT_NE(crash.crash_function_address, 0u);
    EXPECT(frame.address >= crash.crash_function_address);
    EXPECT(frame.address < crash.crash_function_address + 0x400);
}

static void expect_no_paths(ChildCrash const& crash)
{
    auto home = Core::StandardPaths::home_directory();
    auto expect_no_path = [&](StringView text) {
        EXPECT(!text.contains(":\\"sv));
        EXPECT(!text.contains(":/"sv));
        EXPECT(!text.contains(home));
    };
    expect_no_path({ crash.header->assertion.message.data(), crash.header->assertion.length });
    for (auto const& frame : crash.frames)
        expect_no_path({ frame.description.data(), frame.description_length });
}

static bool expect_exception(ChildCrash const& crash, u32 exception_code)
{
    EXPECT_EQ(crash.exit_code, exception_code);
    if (!crash.header.has_value()) {
        FAIL("The child left no crash record");
        return false;
    }
    EXPECT_EQ(static_cast<u32>(crash.header->signal), exception_code);
    EXPECT(crash.header->executable.size == 20 || crash.header->executable.size == 8);
    expect_no_paths(crash);
    return true;
}

TEST_CASE(illegal_instruction_is_recorded)
{
    auto crash = run_child("trap"sv);
    if (!expect_exception(crash, static_cast<u32>(EXCEPTION_ILLEGAL_INSTRUCTION)))
        return;
    expect_frame_in_crash_function(crash, 0);
}

TEST_CASE(breakpoint_is_recorded)
{
    auto crash = run_child("breakpoint"sv);
    if (!expect_exception(crash, static_cast<u32>(EXCEPTION_BREAKPOINT)))
        return;
    expect_frame_in_crash_function(crash, 0);
}

TEST_CASE(abort_is_recorded)
{
    auto crash = run_child("abort"sv);
    EXPECT_EQ(crash.exit_code, abort_exit_code);
    if (!crash.header.has_value()) {
        FAIL("The child left no crash record");
        return;
    }
    EXPECT_EQ(crash.header->signal, SIGABRT);
    EXPECT(crash.frames.size() >= 2);
    EXPECT(any_of(crash.frames, [&](auto const& frame) { return is_in_executable(crash, frame); }));
    expect_no_paths(crash);
}

TEST_CASE(verification_failure_keeps_its_text_and_location)
{
    auto crash = run_child("verify"sv);
    if (!expect_exception(crash, static_cast<u32>(EXCEPTION_ILLEGAL_INSTRUCTION)))
        return;
    auto const& assertion = crash.header->assertion;
    EXPECT_EQ(assertion.kind, 1u);
    EXPECT_EQ((StringView { assertion.message.data(), assertion.length }), "value != 0 at Tests/LibCore/WindowsCrashHandlerChild.cpp:123"sv);
    expect_frame_in_crash_function(crash, 0);
    if (!crash.frames.is_empty())
        EXPECT_NE(crash.frames[0].description_length, 0u);
}

static void expect_fatal_rust_panic(StringView child, StringView mode)
{
    auto crash = run_child(mode, child);
    EXPECT_EQ(crash.exit_code, fast_fail_exit_code);
    if (!crash.header.has_value()) {
        FAIL("The child left no crash record");
        return;
    }
    EXPECT_EQ(crash.header->signal, 0);
    auto const& assertion = crash.header->assertion;
    EXPECT_EQ(assertion.kind, 3u);
    EXPECT((StringView { assertion.message.data(), assertion.length }).starts_with("expected Rust panic at Tests/LibWebView/RustCrashReport.rs:"sv));
    EXPECT(!crash.frames.is_empty());
    EXPECT(any_of(crash.frames, [&](auto const& frame) { return is_in_executable(crash, frame); }));
    expect_no_paths(crash);
}

TEST_CASE(fatal_rust_panic_is_recorded_when_panics_abort)
{
    expect_fatal_rust_panic("TestLibCoreCrashHandlerChild_abort"sv, "rust-panic"sv);
}

TEST_CASE(fatal_rust_panic_on_a_worker_thread_is_recorded_when_panics_abort)
{
    expect_fatal_rust_panic("TestLibCoreCrashHandlerChild_abort"sv, "rust-worker-panic"sv);
}

TEST_CASE(fatal_rust_panic_is_recorded_when_panics_unwind)
{
    expect_fatal_rust_panic("TestLibCoreCrashHandlerChild_unwind"sv, "rust-panic"sv);
}

TEST_CASE(rust_panic_that_cannot_unwind_is_recorded_without_a_backtrace)
{
    auto crash = run_child("rust-cannot-unwind"sv, "TestLibCoreCrashHandlerChild_unwind"sv);
    EXPECT_EQ(crash.exit_code, fast_fail_exit_code);
    if (!crash.header.has_value()) {
        FAIL("The child left no crash record");
        return;
    }
    EXPECT_EQ(crash.header->signal, 0);
    auto const& assertion = crash.header->assertion;
    EXPECT_EQ(assertion.kind, 3u);
    EXPECT((StringView { assertion.message.data(), assertion.length }).starts_with("panic in a function that cannot unwind"sv));
    expect_no_paths(crash);
}

TEST_CASE(clean_exit_leaves_no_record)
{
    auto crash = run_child("exit"sv);
    EXPECT_EQ(crash.exit_code, 0u);
    EXPECT(!crash.header.has_value());
}
