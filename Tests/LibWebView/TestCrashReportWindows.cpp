/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/AnyOf.h>
#include <AK/CharacterTypes.h>
#include <AK/LexicalPath.h>
#include <AK/ScopeGuard.h>
#include <LibCore/DirIterator.h>
#include <LibCore/File.h>
#include <LibCore/Process.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibFileSystem/FileSystem.h>
#include <LibTest/TestCase.h>
#include <LibWebView/CrashReport.h>

#include <AK/Windows.h>

static ByteString test_directory()
{
    auto name = ByteString::formatted("test-crash-report-windows-{}", GetCurrentProcessId());
    return LexicalPath::join(Core::StandardPaths::tempfile_directory(), name).string();
}

static void cleanup()
{
    if (FileSystem::exists(test_directory()))
        MUST(FileSystem::remove(test_directory(), FileSystem::RecursionMode::Allowed));
}

static Vector<ByteString> report_paths()
{
    Vector<ByteString> paths;
    if (!FileSystem::exists(test_directory()))
        return paths;
    Core::DirIterator iterator(test_directory(), Core::DirIterator::SkipDots);
    while (iterator.has_next())
        paths.append(iterator.next_full_path());
    return paths;
}

static ByteString child_path()
{
    auto directory = LexicalPath::dirname(MUST(Core::System::current_executable_path()));
    return LexicalPath::join(directory, "TestLibCoreCrashHandlerChild.exe"sv).string();
}

static u32 crash_child(WebView::CrashReport& report, StringView mode)
{
    Vector<ByteString> arguments { ByteString { mode } };
    Core::ProcessSpawnOptions options {
        .executable = child_path(),
        .arguments = arguments,
        .standard_output = Core::StandardStream::null_device(),
        .standard_error = Core::StandardStream::null_device(),
        .inherited_handles = { { "crash-report"sv, report.handle() } },
    };
    auto process = MUST(Core::Process::spawn(options));
    return static_cast<u32>(MUST(process.wait_for_termination()));
}

static ByteString saved_report_text(WebView::CrashReport& report, u32 exit_code)
{
    MUST(report.save(static_cast<int>(exit_code), test_directory()));
    auto paths = report_paths();
    EXPECT_EQ(paths.size(), 1u);
    if (paths.size() != 1)
        return {};
    auto file = MUST(Core::File::open(paths[0], Core::File::OpenMode::Read));
    return ByteString::copy(MUST(file->read_until_eof()));
}

static bool has_identified_frame(StringView text)
{
    return any_of(text.lines(), [](StringView line) {
        auto parts = line.split_view(' ');
        return parts.size() >= 3 && parts[0].starts_with('#') && parts[1].length() >= 16
            && all_of(parts[1], is_ascii_hex_digit) && parts[2].starts_with("0x"sv);
    });
}

static void expect_no_paths(StringView text)
{
    EXPECT(!text.contains(Core::StandardPaths::home_directory()));
    EXPECT(!text.contains(":\\"sv));
    EXPECT(!text.contains(":/"sv));
}

static void expect_modules_with_names(StringView text)
{
    auto modules = text.find("\nModules (binary build ID, file name):\n"sv);
    auto keys = text.find("\nSymbol server keys (binary build ID, binary timestamp and size, PDB name):\n"sv);
    EXPECT(modules.has_value() && keys.has_value());
    if (!modules.has_value() || !keys.has_value())
        return;
    auto names = text.substring_view(*modules, *keys - *modules);
    EXPECT(names.contains(" TestLibCoreCrashHandlerChild.exe\n"sv));
    EXPECT(names.contains(" KERNEL32.dll\n"sv));
    EXPECT(names.contains(" ntdll.dll\n"sv));
    EXPECT(text.substring_view(*keys).contains(" ntdll.pdb\n"sv));
}

TEST_CASE(an_abort_is_reported_with_its_signal)
{
    cleanup();
    ScopeGuard guard = cleanup;

    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::RequestServer));
    auto exit_code = crash_child(*report, "abort"sv);
    EXPECT_EQ(exit_code, 3u);
    auto text = saved_report_text(*report, exit_code);
    EXPECT(text.contains("\nExit code: 3\n"sv));
    EXPECT(text.contains("\nCaptured signal: SIGABRT\nCaptured signal number: 22\n"sv));
    EXPECT(has_identified_frame(text));
    expect_modules_with_names(text);
    expect_no_paths(text);
}

TEST_CASE(a_failed_verification_is_reported_with_its_text)
{
    cleanup();
    ScopeGuard guard = cleanup;

    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    auto exit_code = crash_child(*report, "verify"sv);
    EXPECT_EQ(exit_code, static_cast<u32>(EXCEPTION_ILLEGAL_INSTRUCTION));
    auto text = saved_report_text(*report, exit_code);
    EXPECT(text.contains("\nTermination exception: EXCEPTION_ILLEGAL_INSTRUCTION\n"sv));
    EXPECT(text.contains("\nVerification failed: value != 0 at Tests/LibCore/WindowsCrashHandlerChild.cpp:123\n"sv));
    expect_modules_with_names(text);
    expect_no_paths(text);
}

TEST_CASE(exits_that_are_not_crashes_leave_no_report)
{
    cleanup();
    ScopeGuard guard = cleanup;

    for (auto exit_code : { 0u, 1u, static_cast<u32>(STATUS_CONTROL_C_EXIT) }) {
        auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
        MUST(report->save(static_cast<int>(exit_code), test_directory()));
    }
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    auto exit_code = crash_child(*report, "exit-with-1"sv);
    EXPECT_EQ(exit_code, 1u);
    MUST(report->save(static_cast<int>(exit_code), test_directory()));
    EXPECT(report_paths().is_empty());
}

TEST_CASE(an_error_returned_from_main_is_reported_with_its_text)
{
    cleanup();
    ScopeGuard guard = cleanup;

    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    auto exit_code = crash_child(*report, "main-error"sv);
    EXPECT_EQ(exit_code, 1u);
    auto text = saved_report_text(*report, exit_code);
    EXPECT(text.contains("\nExit code: 1\n"sv));
    EXPECT(text.contains("\nMain returned error: CreateFileW: Access is denied. (error=5)\n"sv));
}

TEST_CASE(a_crash_without_a_record_leaves_a_minimal_report)
{
    cleanup();
    ScopeGuard guard = cleanup;

    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::Compositor));
    auto text = saved_report_text(*report, static_cast<u32>(STATUS_STACK_BUFFER_OVERRUN));
    EXPECT(text.contains("\nTermination exception: STATUS_STACK_BUFFER_OVERRUN\nTermination exception code: 0xc0000409\n"sv));
    EXPECT(text.contains("\nUnavailable: the process exited without a captured native stack.\n"sv));
}

TEST_CASE(a_read_only_report_goes_with_its_folder)
{
    cleanup();

    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    MUST(report->save(static_cast<int>(STATUS_STACK_BUFFER_OVERRUN), test_directory()));
    EXPECT_EQ(report_paths().size(), 1u);
    MUST(FileSystem::remove(test_directory(), FileSystem::RecursionMode::Allowed));
    EXPECT(!FileSystem::exists(test_directory()));
}

TEST_CASE(a_report_that_cannot_be_removed_stays_read_only)
{
    cleanup();
    ScopeGuard guard = cleanup;

    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    MUST(report->save(static_cast<int>(STATUS_STACK_BUFFER_OVERRUN), test_directory()));
    auto paths = report_paths();
    EXPECT_EQ(paths.size(), 1u);
    if (paths.size() != 1)
        return;

    auto wide_path = MUST(to_wide_string(paths[0]));
    auto* held = CreateFileW(wide_path.data(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING, 0, nullptr);
    EXPECT_NE(held, INVALID_HANDLE_VALUE);
    EXPECT(FileSystem::remove(paths[0], FileSystem::RecursionMode::Disallowed).is_error());
    EXPECT(GetFileAttributesW(wide_path.data()) & FILE_ATTRIBUTE_READONLY);
    WebView::CrashReportStore store { test_directory() };
    EXPECT(store.remove_report(LexicalPath::basename(paths[0])).is_error());
    EXPECT(GetFileAttributesW(wide_path.data()) & FILE_ATTRIBUTE_READONLY);
    CloseHandle(held);

    MUST(store.remove_report(LexicalPath::basename(paths[0])));
    EXPECT(report_paths().is_empty());
}

TEST_CASE(a_record_is_gone_once_nothing_holds_it)
{
    OwnPtr<WebView::CrashReport> report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    wchar_t path[MAX_PATH + 1] {};
    auto length = GetFinalPathNameByHandleW(report->handle().native(), path, MAX_PATH, FILE_NAME_NORMALIZED);
    EXPECT(length > 0 && length < MAX_PATH);
    EXPECT_NE(GetFileAttributesW(path), INVALID_FILE_ATTRIBUTES);
    report.clear();
    EXPECT_EQ(GetFileAttributesW(path), INVALID_FILE_ATTRIBUTES);
}
