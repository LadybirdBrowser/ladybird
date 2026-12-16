/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/LexicalPath.h>
#include <AK/ScopeGuard.h>
#include <LibCore/CrashReportData.h>
#include <LibCore/DirIterator.h>
#include <LibCore/Directory.h>
#include <LibCore/File.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibFileSystem/FileSystem.h>
#include <LibTest/TestCase.h>
#include <LibWebView/CrashReport.h>
#include <LibWebView/CrashReportStore.h>
#include <signal.h>

#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#else
#    include <sys/file.h>
#    include <sys/stat.h>
#    include <sys/wait.h>
#    include <unistd.h>
#endif

#if defined(AK_OS_WINDOWS)
static constexpr int crash_signal = static_cast<int>(EXCEPTION_ACCESS_VIOLATION);
static constexpr auto crash_termination = "Termination exception: EXCEPTION_ACCESS_VIOLATION\nTermination exception code: 0xc0000005\n"sv;
static constexpr i64 windows_epoch_offset_in_100_nanoseconds = 116'444'736'000'000'000;

static FILETIME file_time_from(UnixDateTime time)
{
    auto ticks = static_cast<u64>(time.nanoseconds_since_epoch() / 100 + windows_epoch_offset_in_100_nanoseconds);
    return { static_cast<DWORD>(ticks), static_cast<DWORD>(ticks >> 32) };
}

static void set_modified_time(Core::Handle const& file, UnixDateTime modified)
{
    auto time = file_time_from(modified);
    VERIFY(SetFileTime(file.native(), nullptr, nullptr, &time));
}

static void set_modified_time(ByteString const& path, UnixDateTime modified)
{
    auto wide_path = MUST(to_wide_string(path));
    auto* handle = CreateFileW(wide_path.data(), FILE_WRITE_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        nullptr, OPEN_EXISTING, 0, nullptr);
    VERIFY(handle != INVALID_HANDLE_VALUE);
    set_modified_time(Core::Handle::adopt(handle), modified);
}

static bool lock_like_a_running_browser(Core::Handle const& file)
{
    OVERLAPPED overlapped {};
    overlapped.OffsetHigh = 0x80000000;
    return LockFileEx(file.native(), LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY, 0, 1, 0, &overlapped);
}
#else
static constexpr int crash_signal = SIGSEGV;
static constexpr auto crash_termination = "Termination signal: SIGSEGV\nTermination signal number: 11\n"sv;

static void set_modified_time(Core::Handle const& file, UnixDateTime modified)
{
    auto time = modified.to_timespec();
    timespec times[2] { time, time };
    VERIFY(futimens(file.fd(), times) == 0);
}

static void set_modified_time(ByteString const& path, UnixDateTime modified)
{
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
    set_modified_time(file->handle(), modified);
}

static bool lock_like_a_running_browser(Core::Handle const& file)
{
    return flock(file.fd(), LOCK_EX | LOCK_NB) == 0;
}
#endif

static ByteString test_directory()
{
    auto name = ByteString::formatted("test-crash-report-store-{}", Core::System::getpid());
    return LexicalPath::join(Core::StandardPaths::tempfile_directory(), name).string();
}

static WebView::CrashReportStore test_store()
{
    return WebView::CrashReportStore { test_directory() };
}

static void cleanup()
{
    if (FileSystem::exists(test_directory()))
        MUST(FileSystem::remove(test_directory(), FileSystem::RecursionMode::Allowed));
}

// The time the pending report tests pretend to be at, and the time their reports were last written.
static UnixDateTime const now = UnixDateTime::from_unix_time_parts(2026, 10, 10, 0, 0, 0, 0);

static void write_file(StringView name, StringView contents, UnixDateTime modified = now)
{
    auto directory = MUST(Core::Directory::create(test_directory(), Core::Directory::CreateDirectories::Yes));
    auto file = MUST(directory.open(name, Core::File::OpenMode::Write));
    MUST(file->write_until_depleted(contents.bytes()));
    set_modified_time(file->handle(), modified);
}

// A name the store accepts: a UTC timestamp, a known process, and a six character suffix.
static ByteString report_name(StringView timestamp, StringView process = "ladybird-render"sv)
{
    return ByteString::formatted("{}-{}-abc123.txt", timestamp, process);
}

// The files in the store's directory, or in one of its subdirectories.
static Vector<ByteString> directory_entries(StringView subdirectory = {})
{
    auto path = LexicalPath::join(test_directory(), subdirectory).string();
    Vector<ByteString> names;
    Core::DirIterator iterator(path, Core::DirIterator::SkipDots);
    while (iterator.has_next()) {
        auto name = iterator.next_path();
        if (!FileSystem::is_directory(LexicalPath::join(path, name).string()))
            names.append(move(name));
    }
    return names;
}

TEST_CASE(a_stored_report_is_named_after_the_time_of_the_crash)
{
    cleanup();
    ScopeGuard guard = cleanup;

    auto crashed_at = UnixDateTime::from_seconds_since_epoch(1772000767);
    auto name = MUST(test_store().store_report(WebView::ProcessType::WebContent, "A report\n"sv, crashed_at));
    EXPECT(name.starts_with("2026-02-25T06-26-07Z-ladybird-render-"sv));
    EXPECT(name.ends_with(".txt"sv));
    EXPECT(WebView::CrashReportStore::is_saved_report_name(name));

    auto directory = MUST(Core::Directory::create(test_directory(), Core::Directory::CreateDirectories::No));
    EXPECT_EQ(ByteString::copy(MUST(MUST(directory.open(name, Core::File::OpenMode::Read))->read_until_eof())),
        "A report\n"sv);
}

TEST_CASE(unrelated_files_are_not_reports)
{
    EXPECT(!WebView::CrashReportStore::is_saved_report_name("notes.txt"sv));
    EXPECT(!WebView::CrashReportStore::is_saved_report_name("ladybird-render-abc123.txt"sv));
    EXPECT(!WebView::CrashReportStore::is_saved_report_name("2026-03-04X05-06-07Z-ladybird-render-abc123.txt"sv));
    EXPECT(!WebView::CrashReportStore::is_saved_report_name("2026-03-04T05-06-07Z-Firefox-abc123.txt"sv));
    EXPECT(!WebView::CrashReportStore::is_saved_report_name("2026-03-04T05-06-07Z-ladybird-render-abc123.log"sv));
    EXPECT(WebView::CrashReportStore::is_saved_report_name("2026-03-04T05-06-07Z-ladybird-render-abc123.txt"sv));
    EXPECT(WebView::CrashReportStore::is_saved_report_name("2026-03-04T05-06-07Z-ladybird-webrtc-abc123.txt"sv));
}

TEST_CASE(reports_saved_under_former_process_names_are_still_reports)
{
    EXPECT(WebView::CrashReportStore::is_saved_report_name("2026-03-04T05-06-07Z-WebContent-abc123.txt"sv));
    EXPECT(WebView::CrashReportStore::is_saved_report_name("2026-03-04T05-06-07Z-Browser-abc123.txt"sv));
    EXPECT(!WebView::CrashReportStore::is_saved_report_name("2026-03-04T05-06-07Z-WebContent-ab/c12.txt"sv));
}

TEST_CASE(a_name_cannot_reach_outside_the_store)
{
    EXPECT(!WebView::CrashReportStore::is_saved_report_name("ladybird-render-x/../a.txt"sv));
    EXPECT(!WebView::CrashReportStore::is_saved_report_name("2026-03-04T05-06-07Z-ladybird-render-ab/c12.txt"sv));
    EXPECT(!WebView::CrashReportStore::is_saved_report_name("2026-03-04T05-06-07Z-ladybird-render-abc.12.txt"sv));
}

TEST_CASE(a_website_left_without_its_report_is_removed)
{
    cleanup();
    ScopeGuard guard = cleanup;

    auto store = test_store();
    auto name = report_name("2026-10-05T12-00-00Z"sv);
    write_file(name, "A report\n"sv);
    write_file(ByteString::formatted("{}.website", name), "https://example.com/"sv);
    write_file(ByteString::formatted("{}.website", report_name("2026-10-05T12-00-01Z"sv)), "https://example.org/"sv);

    MUST(store.remove_expired_reports(now));
    EXPECT(store.website(name).has_value());
    EXPECT_EQ(directory_entries().size(), 2u);
}

TEST_CASE(pending_reports_are_listed_newest_first)
{
    cleanup();
    ScopeGuard guard = cleanup;

    write_file(report_name("2026-01-01T00-00-00Z"sv), "Older report\n"sv);
    write_file(report_name("2026-03-04T05-06-07Z"sv), "Newer report\n"sv);

    auto names = MUST(test_store().pending_report_names(now));
    EXPECT_EQ(names.size(), 2u);
    EXPECT_EQ(names[0], report_name("2026-03-04T05-06-07Z"sv));
    EXPECT_EQ(names[1], report_name("2026-01-01T00-00-00Z"sv));

    auto report = MUST(test_store().saved_report(names[0]));
    EXPECT_EQ(report.text, "Newer report\n"sv);
}

TEST_CASE(a_name_the_store_rejects_is_never_read_or_marked)
{
    cleanup();
    ScopeGuard guard = cleanup;

    write_file("notes.txt"sv, "Not a report\n"sv);
    EXPECT(MUST(test_store().pending_report_names(now)).is_empty());
    EXPECT(test_store().saved_report("notes.txt"sv).is_error());
    EXPECT(test_store().mark_seen("../escape.txt"sv).is_error());
    EXPECT(test_store().remove_report("notes.txt"sv).is_error());
}

TEST_CASE(a_seen_report_is_no_longer_pending)
{
    cleanup();
    ScopeGuard guard = cleanup;

    auto name = report_name("2026-03-04T05-06-07Z"sv);
    write_file(name, "A report\n"sv);
    auto store = test_store();

    EXPECT(!MUST(store.pending_report_names(now)).is_empty());
    MUST(store.mark_seen(name));
    MUST(store.mark_seen(name));
    EXPECT(MUST(store.pending_report_names(now)).is_empty());
    EXPECT(directory_entries().is_empty());
    EXPECT_EQ(directory_entries("Seen"sv), Vector<ByteString> { name });

    // A seen report is left on disk, so it can still be read and sent later.
    EXPECT_EQ(MUST(store.saved_report(name)).text, "A report\n"sv);

    write_file(report_name("2026-03-05T05-06-07Z"sv), "Another report\n"sv);
    EXPECT(!MUST(store.pending_report_names(now)).is_empty());
}

TEST_CASE(a_report_older_than_30_days_is_not_pending)
{
    cleanup();
    ScopeGuard guard = cleanup;

    auto stale = report_name("2026-10-05T11-59-59Z"sv);
    auto fresh = report_name("2026-10-05T12-00-00Z"sv, "ladybird"sv);
    write_file(stale, "Too old\n"sv, UnixDateTime::from_unix_time_parts(2026, 10, 5, 11, 59, 59, 0));
    write_file(fresh, "Recent enough\n"sv, UnixDateTime::from_unix_time_parts(2026, 10, 5, 12, 0, 0, 0));
    auto store = test_store();

    auto in_30_days = UnixDateTime::from_unix_time_parts(2026, 11, 4, 12, 0, 0, 0);
    EXPECT_EQ(MUST(store.pending_report_names(in_30_days)), Vector<ByteString> { fresh });
    EXPECT(!MUST(store.pending_report_names(in_30_days)).is_empty());

    auto later = in_30_days + AK::Duration::from_seconds(1);
    EXPECT(MUST(store.pending_report_names(later)).is_empty());
    EXPECT(MUST(store.pending_report_names(later)).is_empty());
}

TEST_CASE(unsent_reports_are_deleted_after_30_days)
{
    cleanup();
    ScopeGuard guard = cleanup;

    auto stale = report_name("2026-10-05T11-59-59Z"sv);
    auto stale_and_seen = report_name("2026-10-05T11-59-58Z"sv);
    auto fresh = report_name("2026-10-05T12-00-00Z"sv, "ladybird"sv);
    auto fresh_and_seen = report_name("2026-10-05T12-00-01Z"sv);
    write_file(stale, "Too old\n"sv, UnixDateTime::from_unix_time_parts(2026, 10, 5, 11, 59, 59, 0));
    write_file(stale_and_seen, "Too old\n"sv, UnixDateTime::from_unix_time_parts(2026, 10, 5, 11, 59, 58, 0));
    write_file(fresh, "Recent enough\n"sv, UnixDateTime::from_unix_time_parts(2026, 10, 5, 12, 0, 0, 0));
    write_file(fresh_and_seen, "Recent enough\n"sv, UnixDateTime::from_unix_time_parts(2026, 10, 5, 12, 0, 1, 0));
    auto store = test_store();
    MUST(store.mark_seen(stale_and_seen));
    MUST(store.mark_seen(fresh_and_seen));

    MUST(store.remove_expired_reports(UnixDateTime::from_unix_time_parts(2026, 11, 4, 12, 0, 0, 0)));
    EXPECT_EQ(directory_entries(), Vector<ByteString> { fresh });
    EXPECT_EQ(directory_entries("Seen"sv), Vector<ByteString> { fresh_and_seen });
}

TEST_CASE(a_stored_report_is_as_old_as_its_crash)
{
    cleanup();
    ScopeGuard guard = cleanup;

    // A crash recovered at a later launch is still as old as when it happened.
    auto store = test_store();
    auto crashed_at = UnixDateTime::from_unix_time_parts(2026, 2, 25, 0, 0, 0, 0);
    auto name = MUST(store.store_report(WebView::ProcessType::Browser, "A report\n"sv, crashed_at));

    EXPECT_EQ(MUST(store.pending_report_names(crashed_at + AK::Duration::from_seconds(30 * 24 * 60 * 60))), Vector<ByteString> { name });
    EXPECT(MUST(store.pending_report_names(crashed_at + AK::Duration::from_seconds(30 * 24 * 60 * 60 + 1))).is_empty());
}

TEST_CASE(a_missing_report_cannot_be_moved)
{
    cleanup();
    ScopeGuard guard = cleanup;

    auto name = report_name("2026-03-04T05-06-07Z"sv);
    auto store = test_store();
    EXPECT(store.mark_seen(name).is_error());
    EXPECT(store.saved_report(name).is_error());
}

TEST_CASE(sending_a_report_removes_it_wherever_it_is)
{
    cleanup();
    ScopeGuard guard = cleanup;

    auto pending_name = report_name("2026-03-04T05-06-07Z"sv);
    auto seen_name = report_name("2026-03-05T05-06-07Z"sv);
    write_file(pending_name, "A report\n"sv);
    write_file(seen_name, "Another report\n"sv);
    auto store = test_store();
    MUST(store.mark_seen(seen_name));

    MUST(store.remove_report(pending_name));
    MUST(store.remove_report(seen_name));
    EXPECT(directory_entries().is_empty());
    EXPECT(directory_entries("Seen"sv).is_empty());
}

TEST_CASE(retention_only_drops_the_oldest_seen_reports)
{
    cleanup();
    ScopeGuard guard = cleanup;

    auto store = test_store();
    auto store_report_modified_at = [&](u32 index, time_t modified) {
        auto crashed_at = UnixDateTime::from_seconds_since_epoch(1772000000 + index);
        auto name = MUST(store.store_report(WebView::ProcessType::WebContent, "A report\n"sv, crashed_at));
        set_modified_time(LexicalPath::join(test_directory(), name).string(), UnixDateTime::from_seconds_since_epoch(modified));
        return name;
    };

    // Older than every seen report, but still awaiting review.
    Vector<ByteString> awaiting_review;
    for (u32 i = 0; i < 3; ++i)
        awaiting_review.append(store_report_modified_at(i, 500 + i));

    Vector<ByteString> seen;
    for (u32 i = 0; i < 21; ++i) {
        seen.append(store_report_modified_at(100 + i, 1000 + i));
        MUST(store.mark_seen(seen.last()));
    }

    auto entries = directory_entries();
    EXPECT_EQ(entries.size(), awaiting_review.size());
    for (auto const& name : awaiting_review)
        EXPECT(entries.contains_slow(name));

    auto seen_entries = directory_entries("Seen"sv);
    EXPECT_EQ(seen_entries.size(), 20u);
    EXPECT(!seen_entries.contains_slow(seen[0]));
    for (auto const& name : seen.span().slice(1))
        EXPECT(seen_entries.contains_slow(name));
}

// A record as a browser leaves it when it crashes, with the description of its build that it recorded when it started,
// if any.
static ByteString write_pending_report(int signal, time_t modified, Optional<StringView> build_description = {}, Core::CrashReportData::FailureKind assertion_kind = Core::CrashReportData::FailureKind::None)
{
    Core::CrashReportData::ReportHeader header {};
    header.magic = Core::CrashReportData::report_magic;
    header.signal = signal;
    header.assertion.kind = assertion_kind;

    auto directory = MUST(Core::Directory::create(test_directory(), Core::Directory::CreateDirectories::Yes));
    auto name = "Browser-abc123.pending"sv;
    auto file = MUST(directory.open(name, Core::File::OpenMode::ReadWrite));
    MUST(file->write_until_depleted({ &header, sizeof(header) }));

    WebView::CrashReport record { move(file), WebView::ProcessType::Browser };
    if (build_description.has_value())
        MUST(record.record_build_description(*build_description));

    set_modified_time(record.handle(), UnixDateTime::from_seconds_since_epoch(modified));
    return name;
}

static ByteString recovered_report_text()
{
    auto entries = directory_entries();
    VERIFY(entries.size() == 1);
    auto directory = MUST(Core::Directory::create(test_directory(), Core::Directory::CreateDirectories::No));
    return ByteString::copy(MUST(MUST(directory.open(entries[0], Core::File::OpenMode::Read))->read_until_eof()));
}

TEST_CASE(the_report_being_offered_survives_retention)
{
    cleanup();
    ScopeGuard guard = cleanup;

    auto store = test_store();
    auto write_report_modified_at = [&](StringView timestamp, time_t modified) {
        auto name = report_name(timestamp);
        write_file(name, "A report\n"sv, UnixDateTime::from_seconds_since_epoch(modified));
        return name;
    };

    // An older report still awaits review while the seen reports are at their limit.
    auto offered = write_report_modified_at("2026-01-01T00-00-00Z"sv, 500);
    Vector<ByteString> seen;
    for (u32 i = 0; i < 20; ++i) {
        seen.append(write_report_modified_at(ByteString::formatted("2026-02-01T00-00-{:02}Z", i), 1000 + i));
        MUST(store.mark_seen(seen.last()));
    }

    // The oldest of the other seen reports goes instead.
    MUST(store.mark_seen(offered));
    auto seen_entries = directory_entries("Seen"sv);
    EXPECT_EQ(seen_entries.size(), 20u);
    EXPECT(seen_entries.contains_slow(offered));
    EXPECT(!seen_entries.contains_slow(seen[0]));
    EXPECT_EQ(MUST(store.saved_report(offered)).text, "A report\n"sv);
}

TEST_CASE(a_recovered_browser_crash_keeps_the_time_it_crashed)
{
    cleanup();
    ScopeGuard guard = cleanup;

    write_pending_report(crash_signal, 1772000767);
    EXPECT_EQ(MUST(test_store().recover_pending_reports()), 1u);

    auto entries = directory_entries();
    EXPECT_EQ(entries.size(), 1u);
    // Not the time of this launch, which is what a report named after "now" would record.
    EXPECT(entries[0].starts_with("2026-02-25T06-26-07Z-ladybird-"sv));

    auto directory = MUST(Core::Directory::create(test_directory(), Core::Directory::CreateDirectories::No));
    auto text = ByteString::copy(MUST(MUST(directory.open(entries[0], Core::File::OpenMode::Read))->read_until_eof()));
    // The report says so itself, so reading it needs nothing from its name.
    EXPECT(text.contains("\nCrashed at: 2026-02-25T06:26:07Z\n"sv));
    EXPECT(text.contains(crash_termination));
}

TEST_CASE(a_recovered_browser_crash_describes_the_build_that_crashed)
{
    cleanup();
    ScopeGuard guard = cleanup;

    // The launch that recovers a crash can be another build, for instance after an update.
    write_pending_report(crash_signal, 1772000767,
        "Version: 0.1-before-the-update\nPlatform: OldOS\nArchitecture: x86_64\nBuild configuration: release\n"sv);
    EXPECT_EQ(MUST(test_store().recover_pending_reports()), 1u);

    auto text = recovered_report_text();
    EXPECT(text.contains("Version: 0.1-before-the-update\nPlatform: OldOS\n"sv));
    EXPECT(!text.contains(WebView::CrashReport::describe_current_build(WebView::ProcessType::Browser)));
    EXPECT(!text.contains("unavailable, the browser"sv));
}

TEST_CASE(a_recovered_browser_crash_without_a_recorded_build_does_not_describe_the_recovering_one)
{
    cleanup();
    ScopeGuard guard = cleanup;

    write_pending_report(crash_signal, 1772000767);
    EXPECT_EQ(MUST(test_store().recover_pending_reports()), 1u);

    auto text = recovered_report_text();
    EXPECT(text.contains("Build information: unavailable, the browser that crashed did not record it\n"sv));
    EXPECT(!text.contains("Version: "sv));
    EXPECT(!text.contains("Platform: "sv));
}

TEST_CASE(a_recorded_build_that_is_not_plain_text_is_not_trusted)
{
    cleanup();
    ScopeGuard guard = cleanup;

    write_pending_report(crash_signal, 1772000767, "Version: 1.0\n\x1b[31mPlatform: injected\n"sv);
    EXPECT_EQ(MUST(test_store().recover_pending_reports()), 1u);

    auto text = recovered_report_text();
    EXPECT(text.contains("Build information: unavailable"sv));
    EXPECT(!text.contains("injected"sv));
}

TEST_CASE(a_pending_report_held_by_a_running_browser_is_left_alone)
{
    cleanup();
    ScopeGuard guard = cleanup;

    auto name = write_pending_report(crash_signal, 1772000767);
    auto directory = MUST(Core::Directory::create(test_directory(), Core::Directory::CreateDirectories::No));
    auto held = MUST(directory.open(name, Core::File::OpenMode::Read));

    // A live browser holds this lock for its lifetime. Process IDs get recycled, so they could not
    // tell a running browser from an unrelated process that inherited its number.
    VERIFY(lock_like_a_running_browser(held->handle()));
    EXPECT_EQ(MUST(test_store().recover_pending_reports()), 0u);

    held->close();
    EXPECT_EQ(MUST(test_store().recover_pending_reports()), 1u);
}

TEST_CASE(a_recovered_browser_crash_with_an_impossible_time_is_named_after_its_recovery)
{
    cleanup();
    ScopeGuard guard = cleanup;

    write_pending_report(crash_signal, -86400);
    EXPECT_EQ(MUST(test_store().recover_pending_reports()), 1u);
    auto entries = directory_entries();
    EXPECT_EQ(entries.size(), 1u);
    if (!entries.is_empty())
        EXPECT(!entries[0].starts_with("1969-"sv));
}

TEST_CASE(a_report_cannot_be_named_after_an_impossible_time)
{
    cleanup();
    ScopeGuard guard = cleanup;

    auto store = test_store();
    EXPECT(store.store_report(WebView::ProcessType::WebContent, "A report\n"sv, UnixDateTime::from_seconds_since_epoch(-1)).is_error());
    EXPECT(store.store_report(WebView::ProcessType::WebContent, "A report\n"sv, UnixDateTime::from_unix_time_parts(3000, 1, 1, 0, 0, 0, 0)).is_error());
}

TEST_CASE(a_pending_report_without_a_captured_signal_is_discarded)
{
    cleanup();
    ScopeGuard guard = cleanup;

    // A clean exit leaves no signal behind, and must not be reported as a crash.
    write_pending_report(0, 1772000767);
    EXPECT_EQ(MUST(test_store().recover_pending_reports()), 0u);
    EXPECT(directory_entries().is_empty());
}

#if !defined(AK_OS_WINDOWS)
TEST_CASE(a_browser_that_crashes_is_recovered_by_the_next_launch)
{
    cleanup();
    ScopeGuard guard = cleanup;

    // The crash happens in a child, which stands in for the browser. Crashing the browser application itself would
    // have the operating system report it to the user.
    auto store = test_store();
    auto child = fork();
    VERIFY(child >= 0);
    if (child == 0) {
        if (store.initialize_browser_crash_handler().is_error())
            _exit(1);
        raise(SIGSEGV);
        _exit(1);
    }

    int status = 0;
    VERIFY(waitpid(child, &status, 0) == child);
    EXPECT(WIFSIGNALED(status) && WTERMSIG(status) == SIGSEGV);

    EXPECT_EQ(MUST(store.recover_pending_reports()), 1u);
    auto entries = directory_entries();
    EXPECT_EQ(entries.size(), 1u);
    EXPECT(entries[0].contains("-ladybird-"sv));

    auto directory = MUST(Core::Directory::create(test_directory(), Core::Directory::CreateDirectories::No));
    auto text = ByteString::copy(MUST(MUST(directory.open(entries[0], Core::File::OpenMode::Read))->read_until_eof()));
    EXPECT(text.contains("Process: ladybird\n"sv));
    EXPECT(text.contains(WebView::CrashReport::describe_current_build(WebView::ProcessType::Browser)));
    EXPECT(text.contains("Termination signal: SIGSEGV\nTermination signal number: 11\n"sv));
    EXPECT(text.contains("Native stack"sv));
}
#endif

#if defined(AK_OS_WINDOWS)
TEST_CASE(a_recovered_browser_rust_panic_ended_the_process_by_fast_fail)
{
    cleanup();
    ScopeGuard guard = cleanup;

    write_pending_report(0, 1772000767, {}, Core::CrashReportData::FailureKind::RustPanic);
    EXPECT_EQ(MUST(test_store().recover_pending_reports()), 1u);

    auto text = recovered_report_text();
    EXPECT(text.contains("Termination exception: STATUS_STACK_BUFFER_OVERRUN\nTermination exception code: 0xc0000409\n"sv));
    EXPECT(text.contains("Rust panic: "sv));
}

TEST_CASE(a_pending_report_with_a_failed_verification_but_no_exception_is_discarded)
{
    cleanup();
    ScopeGuard guard = cleanup;

    write_pending_report(0, 1772000767, {}, Core::CrashReportData::FailureKind::Verification);
    EXPECT_EQ(MUST(test_store().recover_pending_reports()), 0u);
    EXPECT(directory_entries().is_empty());
}
#endif

TEST_CASE(waiting_reports_are_limited_and_the_oldest_go_first)
{
    cleanup();
    ScopeGuard guard = cleanup;

    auto store = test_store();
    Vector<ByteString> names;
    for (i64 index = 0; index <= 100; ++index) {
        auto crashed_at = now - AK::Duration::from_seconds(1000 - index);
        names.append(MUST(store.store_report(WebView::ProcessType::WebContent, "A report\n"sv, crashed_at)));
        if (index == 0)
            MUST(store.save_website(names.first(), "https://example.com/"sv));
    }

    auto waiting = MUST(store.pending_report_names(now));
    EXPECT_EQ(waiting.size(), 100u);
    EXPECT(!waiting.contains_slow(names.first()));
    EXPECT(waiting.contains_slow(names.last()));
    EXPECT(!store.website(names.first()).has_value());
}
