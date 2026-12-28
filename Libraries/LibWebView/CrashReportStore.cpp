/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/CharacterTypes.h>
#include <AK/LexicalPath.h>
#include <AK/NeverDestroyed.h>
#include <AK/QuickSort.h>
#include <AK/Random.h>
#include <AK/ScopeGuard.h>
#include <AK/StringBuilder.h>
#include <LibCore/CrashHandler.h>
#include <LibCore/CrashReportData.h>
#include <LibCore/DirIterator.h>
#include <LibCore/Directory.h>
#include <LibCore/File.h>
#include <LibCore/Process.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibWebView/CrashReport.h>
#include <LibWebView/CrashReportStore.h>
#include <LibWebView/ProcessManager.h>

#if defined(AK_OS_WINDOWS)
#    include <AK/Utf16View.h>

#    include <AK/Windows.h>

#    include <aclapi.h>
#else
#    include <fcntl.h>
#    include <stdlib.h>
#    include <time.h>
#    include <unistd.h>
#endif

namespace WebView {

using namespace Core::CrashReportData;

ByteString CrashReportStore::default_directory()
{
    return LexicalPath::join(Core::StandardPaths::user_data_directory(), "Ladybird"sv, "CrashReports"sv).string();
}

// The browser's own store. It moves into the profile once the profile is known.
CrashReportStore& CrashReportStore::the()
{
    static NeverDestroyed<CrashReportStore> store { default_directory() };
    return *store;
}

bool CrashReportStore::is_saved_report_name(StringView name)
{
    constexpr auto timestamp_pattern = "####-##-##T##-##-##Z-"sv;
    if (!name.ends_with(".txt"sv) || name.length() <= timestamp_pattern.length())
        return false;
    for (size_t i = 0; i < timestamp_pattern.length(); ++i) {
        if (timestamp_pattern[i] == '#' ? !is_ascii_digit(name[i]) : name[i] != timestamp_pattern[i])
            return false;
    }
    auto suffix = name.substring_view(timestamp_pattern.length());
    auto has_process_name = [&](StringView process_name) {
        auto prefix = ByteString::formatted("{}-", process_name);
        if (!suffix.starts_with(prefix) || suffix.length() != prefix.length() + 10)
            return false;
        // Only the characters the store names files with, so a name never reaches outside its directory.
        return all_of(suffix.substring_view(prefix.length(), 6), is_ascii_alphanumeric);
    };
    for (auto type : { ProcessType::Browser, ProcessType::WebContent,
             ProcessType::RequestServer, ProcessType::ImageDecoder, ProcessType::MediaServer, ProcessType::AudioServer, ProcessType::CameraServer, ProcessType::ScreenCaptureServer, ProcessType::VideoDecoderServer, ProcessType::Compositor, ProcessType::WebRTCClient }) {
        if (has_process_name(process_name_from_type(type)))
            return true;
    }
    // NB: Reports saved before the processes were named after their executables may hold private data too, so they
    //     are listed, pruned and removed like any other.
    for (auto process_name : { "Browser"sv, "WebContent"sv, "RequestServer"sv, "ImageDecoder"sv, "MediaServer"sv, "AudioServer"sv, "VideoDecoderServer"sv, "Compositor"sv, "WebRTCClient"sv }) {
        if (has_process_name(process_name))
            return true;
    }
    return false;
}

bool CrashReportStore::is_reportable_crash_time(UnixDateTime time)
{
    return time >= UnixDateTime::epoch() && time < UnixDateTime::from_unix_time_parts(3000, 1, 1, 0, 0, 0, 0);
}

static constexpr auto seen_directory_name = "Seen"sv;
static constexpr auto pending_prefix = "Browser-"sv;
static constexpr auto pending_suffix = ".pending"sv;
static constexpr u64 maximum_report_size = 1048576;
static constexpr size_t retained_report_count = 20;
static constexpr size_t maximum_waiting_report_count = 100;
static constexpr auto maximum_unsent_report_age = AK::Duration::from_seconds(30ll * 24 * 60 * 60);

static NeverDestroyed<ByteString> s_browser_pending_path;
static NeverDestroyed<OwnPtr<CrashReport>> s_browser_crash_report;

struct ReportFileStatus {
    UnixDateTime modified;
    u64 size { 0 };
};

#if defined(AK_OS_WINDOWS)

static constexpr i64 windows_epoch_offset_in_100_nanoseconds = 116'444'736'000'000'000;
static constexpr i64 windows_epoch_offset_in_seconds = 11'644'473'600;

static Error error_from_file_operation()
{
    auto error = GetLastError();
    if (error == ERROR_FILE_NOT_FOUND || error == ERROR_PATH_NOT_FOUND)
        return Error::from_errno(ENOENT);
    return Error::from_windows_error(error);
}

static ErrorOr<Vector<wchar_t>> wide_path_in(Core::Directory const& directory, StringView name)
{
    return to_wide_string(LexicalPath::join(directory.path().string(), name).string());
}

static bool token_identifies(HANDLE token, TOKEN_INFORMATION_CLASS information_class, PSID owner)
{
    DWORD size = 0;
    GetTokenInformation(token, information_class, nullptr, 0, &size);
    auto buffer = ByteBuffer::create_uninitialized(size);
    if (buffer.is_error() || !GetTokenInformation(token, information_class, buffer.value().data(), size, &size))
        return false;
    auto* sid = information_class == TokenUser
        ? reinterpret_cast<TOKEN_USER*>(buffer.value().data())->User.Sid
        : reinterpret_cast<TOKEN_OWNER*>(buffer.value().data())->Owner;
    return EqualSid(owner, sid);
}

static bool token_is_among(HANDLE token, WELL_KNOWN_SID_TYPE group, PSID owner)
{
    Array<u8, SECURITY_MAX_SID_SIZE> group_sid;
    DWORD group_sid_size = group_sid.size();
    if (!CreateWellKnownSid(group, nullptr, group_sid.data(), &group_sid_size) || !EqualSid(owner, group_sid.data()))
        return false;

    DWORD size = 0;
    GetTokenInformation(token, TokenGroups, nullptr, 0, &size);
    auto buffer = ByteBuffer::create_uninitialized(size);
    if (buffer.is_error() || !GetTokenInformation(token, TokenGroups, buffer.value().data(), size, &size))
        return false;
    auto const& groups = *reinterpret_cast<TOKEN_GROUPS const*>(buffer.value().data());
    SID_AND_ATTRIBUTES const* entries = groups.Groups;
    for (DWORD i = 0; i < groups.GroupCount; ++i) {
        if (EqualSid(entries[i].Sid, group_sid.data()))
            return true;
    }
    return false;
}

static ErrorOr<void> ensure_owned_by_current_user(HANDLE handle)
{
    PSID owner = nullptr;
    PSECURITY_DESCRIPTOR descriptor = nullptr;
    if (auto error = GetSecurityInfo(handle, SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION, &owner, nullptr, nullptr, nullptr, &descriptor); error != ERROR_SUCCESS)
        return Error::from_windows_error(error);
    ScopeGuard free_descriptor = [&] { LocalFree(descriptor); };

    HANDLE token = nullptr;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token))
        return Error::from_windows_error();
    ScopeGuard close_token = [&] { CloseHandle(token); };
    if (token_identifies(token, TokenUser, owner) || token_identifies(token, TokenOwner, owner)
        || token_is_among(token, WinBuiltinAdministratorsSid, owner))
        return {};
    return Error::from_string_literal("Crash report directory is not owned by the current user");
}

static ErrorOr<Core::Directory> open_report_directory(ByteString const& path,
    Core::Directory::CreateDirectories create_directories = Core::Directory::CreateDirectories::Yes)
{
    if (create_directories == Core::Directory::CreateDirectories::Yes)
        (void)TRY(Core::Directory::create(path, create_directories));
    auto file = TRY(Core::File::open(path, Core::File::OpenMode::Read | Core::File::OpenMode::NoFollow));
    auto status = TRY(file->stat());
    if (!(status.st_mode & S_IFDIR))
        return Error::from_errno(ENOTDIR);
    TRY(ensure_owned_by_current_user(file->handle().native()));
    return Core::Directory::adopt_handle(file->leak_handle(), LexicalPath { path });
}

static Optional<ReportFileStatus> regular_file_status(DWORD attributes, FILETIME modified, DWORD size_high, DWORD size_low)
{
    if (attributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT))
        return {};
    auto ticks = (static_cast<u64>(modified.dwHighDateTime) << 32) | modified.dwLowDateTime;
    auto seconds = static_cast<i64>(ticks / 10'000'000) - windows_epoch_offset_in_seconds;
    auto modified_time = UnixDateTime::from_seconds_since_epoch(seconds) + AK::Duration::from_nanoseconds(static_cast<i64>(ticks % 10'000'000) * 100);
    return ReportFileStatus { modified_time, (static_cast<u64>(size_high) << 32) | size_low };
}

static Optional<ReportFileStatus> owned_regular_file_at(Core::Directory const& directory, StringView name)
{
    auto path = wide_path_in(directory, name);
    WIN32_FILE_ATTRIBUTE_DATA data {};
    if (path.is_error() || !GetFileAttributesExW(path.value().data(), GetFileExInfoStandard, &data))
        return {};
    return regular_file_status(data.dwFileAttributes, data.ftLastWriteTime, data.nFileSizeHigh, data.nFileSizeLow);
}

static Optional<ReportFileStatus> owned_regular_file(Core::File const& file)
{
    BY_HANDLE_FILE_INFORMATION information {};
    if (!GetFileInformationByHandle(file.handle().native(), &information))
        return {};
    return regular_file_status(information.dwFileAttributes, information.ftLastWriteTime, information.nFileSizeHigh, information.nFileSizeLow);
}

static ErrorOr<void> remove_file_at(Core::Directory const& directory, StringView name)
{
    auto path = TRY(wide_path_in(directory, name));
    auto attributes = GetFileAttributesW(path.data());
    if (attributes == INVALID_FILE_ATTRIBUTES)
        return error_from_file_operation();
    auto is_read_only = (attributes & FILE_ATTRIBUTE_READONLY) && !(attributes & FILE_ATTRIBUTE_REPARSE_POINT);
    if (is_read_only)
        SetFileAttributesW(path.data(), attributes & ~FILE_ATTRIBUTE_READONLY);
    if (!DeleteFileW(path.data())) {
        auto error = error_from_file_operation();
        if (is_read_only)
            SetFileAttributesW(path.data(), attributes);
        return error;
    }
    return {};
}

static ErrorOr<void> sync_directory(Core::Directory const&)
{
    return {};
}

static ErrorOr<void> move_file(Core::Directory const& from, Core::Directory const& to, StringView name)
{
    auto from_path = TRY(wide_path_in(from, name));
    auto to_path = TRY(wide_path_in(to, name));
    if (!MoveFileExW(from_path.data(), to_path.data(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH))
        return error_from_file_operation();
    return {};
}

static ErrorOr<void> finish_report_file(Core::File& file, UnixDateTime crashed_at)
{
    FILE_BASIC_INFO information {};
    information.LastWriteTime.QuadPart = crashed_at.nanoseconds_since_epoch() / 100 + windows_epoch_offset_in_100_nanoseconds;
    information.FileAttributes = FILE_ATTRIBUTE_READONLY;
    if (!SetFileInformationByHandle(file.handle().native(), FileBasicInfo, &information, sizeof(information)))
        return Error::from_windows_error();
    if (!FlushFileBuffers(file.handle().native()))
        return Error::from_windows_error();
    return {};
}

static void remove_path(ByteString const& path)
{
    if (auto wide_path = to_wide_string(path); !wide_path.is_error())
        DeleteFileW(wide_path.value().data());
}

static ErrorOr<void> open_with_system_handler(ByteString const& path)
{
    Array<wchar_t, MAX_PATH + 1> windows_directory;
    auto length = GetSystemWindowsDirectoryW(windows_directory.data(), windows_directory.size());
    if (length == 0 || length >= windows_directory.size())
        return Error::from_windows_error();
    auto directory = TRY(Utf16View { reinterpret_cast<char16_t const*>(windows_directory.data()), length }.to_utf8());

    Vector<ByteString> arguments { path.replace("/"sv, "\\"sv, ReplaceMode::All) };
    TRY(Core::Process::spawn({
        .executable = ByteString::formatted("{}\\explorer.exe", directory),
        .arguments = arguments,
    }));
    return {};
}

#else

static ErrorOr<Core::Directory> open_report_directory(ByteString const& path,
    Core::Directory::CreateDirectories create_directories = Core::Directory::CreateDirectories::Yes)
{
    auto directory = TRY(Core::Directory::create(path, create_directories, 0700));
    auto status = TRY(directory.stat());
    if (status.st_uid != getuid())
        return Error::from_string_literal("Crash report directory is not owned by the current user");
    TRY(Core::System::fchmod(directory.fd(), 0700));
    return directory;
}

static Optional<ReportFileStatus> owned_regular_file_status(struct stat const& status)
{
    if (!S_ISREG(status.st_mode) || status.st_uid != getuid())
        return {};
#    if defined(AK_OS_MACOS)
    auto modified = status.st_mtimespec;
#    else
    auto modified = status.st_mtim;
#    endif
    return ReportFileStatus { UnixDateTime::from_unix_timespec(modified), static_cast<u64>(status.st_size) };
}

static Optional<ReportFileStatus> owned_regular_file_at(Core::Directory const& directory, StringView name)
{
    auto status = Core::System::fstatat(directory.fd(), name, AT_SYMLINK_NOFOLLOW);
    if (status.is_error())
        return {};
    return owned_regular_file_status(status.value());
}

static Optional<ReportFileStatus> owned_regular_file(Core::File const& file)
{
    auto status = file.stat();
    if (status.is_error())
        return {};
    return owned_regular_file_status(status.value());
}

static ErrorOr<void> remove_file_at(Core::Directory const& directory, StringView name)
{
    if (unlinkat(directory.fd(), ByteString { name }.characters(), 0) < 0)
        return Error::from_errno(errno);
    return {};
}

static ErrorOr<void> sync_directory(Core::Directory const& directory)
{
    if (fsync(directory.fd()) < 0)
        return Error::from_errno(errno);
    return {};
}

static ErrorOr<void> move_file(Core::Directory const& from, Core::Directory const& to, StringView name)
{
    TRY(Core::System::renameat(from.fd(), name, to.fd(), name));
    // The move is only durable once both directories are, or a report could be offered again.
    TRY(sync_directory(to));
    TRY(sync_directory(from));
    return {};
}

static ErrorOr<void> finish_report_file(Core::File& file, UnixDateTime crashed_at)
{
    auto modified = crashed_at.to_timespec();
    timespec times[2] { modified, modified };
    if (futimens(file.fd(), times) < 0)
        return Error::from_errno(errno);
    TRY(Core::System::fchmod(file.fd(), 0400));
    if (fsync(file.fd()) < 0)
        return Error::from_errno(errno);
    return {};
}

static void remove_path(ByteString const& path)
{
    (void)unlink(path.characters());
}

// Opens a file or directory in whatever the user's system opens it with.
static ErrorOr<void> open_with_system_handler(ByteString const& path)
{
    Vector<ByteString> arguments { path };
#    if defined(AK_OS_MACOS)
    TRY(Core::Process::spawn("/usr/bin/open"sv, arguments));
#    else
    TRY(Core::Process::spawn({
        .executable = "xdg-open"sv,
        .search_for_executable_in_path = true,
        .arguments = arguments,
    }));
#    endif
    return {};
}

#endif

// Creates a file that did not exist yet, named with random characters between the prefix and suffix. Where the system
// allows it, the file is created relative to the directory's descriptor, so it lands in the directory that was checked
// whatever happens to the path. Windows opens it by its path.
static ErrorOr<NonnullOwnPtr<Core::File>> create_unique_file(Core::Directory const& directory, StringView prefix,
    StringView suffix, ByteString& name)
{
    static constexpr auto characters = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"sv;
    static constexpr size_t random_length = 6;
    static constexpr size_t attempts = 100;

    for (size_t attempt = 0; attempt < attempts; ++attempt) {
        StringBuilder builder;
        builder.append(prefix);
        for (size_t i = 0; i < random_length; ++i)
            builder.append(characters[get_random_uniform(characters.length())]);
        builder.append(suffix);
        auto candidate = builder.to_byte_string();

        auto file = directory.open(candidate,
            Core::File::OpenMode::ReadWrite | Core::File::OpenMode::MustBeNew | Core::File::OpenMode::NoFollow, 0600);
        if (file.is_error() && file.error().code() == EEXIST)
            continue;
        name = move(candidate);
        return file;
    }
    return Error::from_errno(EEXIST);
}

static ErrorOr<ByteString> read_owned_file(Core::Directory const& directory, ByteString const& name)
{
    auto file = TRY(directory.open(name, Core::File::OpenMode::Read | Core::File::OpenMode::NoFollow));
    auto status = owned_regular_file(*file);
    if (!status.has_value() || status->size > maximum_report_size)
        return Error::from_string_literal("Invalid crash report file");
    return ByteString::copy(TRY(file->read_until_eof()));
}

// The user has been asked about the reports in here, so every report left at the top level still awaits an answer.
static ErrorOr<Core::Directory> open_seen_directory(Core::Directory const& directory)
{
    return open_report_directory(directory.path().append(seen_directory_name).string());
}

// The seen reports get their directory once the first of them is marked, so until then there are none.
static ErrorOr<Optional<Core::Directory>> open_seen_directory_if_exists(Core::Directory const& directory)
{
    auto seen_directory = open_report_directory(directory.path().append(seen_directory_name).string(),
        Core::Directory::CreateDirectories::No);
    if (seen_directory.is_error() && seen_directory.error().code() == ENOENT)
        return OptionalNone {};
    return TRY(move(seen_directory));
}

// Moving is atomic, so a report is always in exactly one of the two directories. Moving it where it already is succeeds.
static ErrorOr<void> move_report(Core::Directory const& from, Core::Directory const& to, ByteString const& name)
{
    if (owned_regular_file_at(from, name).has_value())
        return move_file(from, to, name);
    if (owned_regular_file_at(to, name).has_value())
        return {};
    return Error::from_string_literal("Crash report no longer exists");
}

static constexpr auto website_suffix = ".website"sv;

static ByteString website_file_name(StringView report_name)
{
    return ByteString::formatted("{}{}", report_name, website_suffix);
}

static void remove_website(Core::Directory const& directory, StringView report_name)
{
    (void)remove_file_at(directory, website_file_name(report_name));
}

// Bound disk use by a directory of reports. Unrelated files and symlinks are ignored.
static void apply_retention(Core::Directory const& directory, ByteString const& offered_name, size_t maximum_count)
{
    struct RetainedReport {
        ByteString name;
        UnixDateTime modified;
    };

    Vector<RetainedReport> reports;
    Core::DirIterator iterator(directory.path().string(), Core::DirIterator::SkipDots);
    while (iterator.has_next()) {
        auto name = iterator.next_path();
        if (!CrashReportStore::is_saved_report_name(name))
            continue;
        auto status = owned_regular_file_at(directory, name);
        if (!status.has_value())
            continue;
        reports.append({ move(name), status->modified });
    }

    quick_sort(reports, [](auto const& a, auto const& b) { return a.modified < b.modified; });
    // The report just offered is kept however old it is, so it can still be read and sent. An older one goes instead.
    auto excess_count = reports.size() > maximum_count ? reports.size() - maximum_count : 0;
    for (auto const& report : reports) {
        if (excess_count == 0)
            break;
        if (report.name == offered_name)
            continue;
        (void)remove_file_at(directory, report.name);
        remove_website(directory, report.name);
        --excess_count;
    }
}

ErrorOr<CrashReportStore::SavedReport> CrashReportStore::saved_report(ByteString const& name) const
{
    if (!is_saved_report_name(name))
        return Error::from_string_literal("Invalid crash report name");
    auto directory = TRY(open_report_directory(m_directory));
    auto text = read_owned_file(directory, name);
    if (text.is_error() && text.error().code() == ENOENT) {
        if (auto seen_directory = TRY(open_seen_directory_if_exists(directory)); seen_directory.has_value())
            text = read_owned_file(*seen_directory, name);
    }
    // NB: GCC does not destroy the copied name when TRY returns from inside the braces, so the text is taken first.
    auto report_text = TRY(move(text));
    return SavedReport { name, move(report_text) };
}

ErrorOr<Vector<ByteString>> CrashReportStore::pending_report_names(UnixDateTime now) const
{
    // Runs on every launch, so this only lists names instead of reading every report.
    auto directory = TRY(open_report_directory(m_directory));
    auto earliest_time = now - maximum_unsent_report_age;

    Vector<ByteString> names;
    Core::DirIterator iterator(directory.path().string(), Core::DirIterator::SkipDots);
    while (iterator.has_next()) {
        auto name = iterator.next_path();
        if (!is_saved_report_name(name))
            continue;

        // A report is written when its process crashes, and stamped with the crash time when it is recovered later.
        auto status = owned_regular_file_at(directory, name);
        if (status.has_value() && status->modified >= earliest_time)
            names.append(move(name));
    }
    // Names begin with the crash time, so this orders the most recent crash first.
    quick_sort(names, [](auto const& a, auto const& b) { return a > b; });
    return names;
}

// Without an earliest time, every report goes.
static void remove_reports_older_than(Core::Directory const& directory, Optional<UnixDateTime> earliest_time)
{
    Core::DirIterator iterator(directory.path().string(), Core::DirIterator::SkipDots);
    while (iterator.has_next()) {
        auto name = iterator.next_path();
        if (!CrashReportStore::is_saved_report_name(name))
            continue;
        auto status = owned_regular_file_at(directory, name);
        if (!status.has_value())
            continue;
        if (!earliest_time.has_value() || status->modified < *earliest_time) {
            (void)remove_file_at(directory, name);
            remove_website(directory, name);
        }
    }
}

// A website goes after its report, so stopping between the two can leave it behind without one.
static void remove_orphaned_websites(Core::Directory const& directory)
{
    Core::DirIterator iterator(directory.path().string(), Core::DirIterator::SkipDots);
    while (iterator.has_next()) {
        auto name = iterator.next_path();
        if (!name.ends_with(website_suffix))
            continue;
        if (!owned_regular_file_at(directory, name.substring_view(0, name.length() - website_suffix.length())).has_value())
            (void)remove_file_at(directory, name);
    }
}

ErrorOr<void> CrashReportStore::remove_reports(Optional<UnixDateTime> earliest_time) const
{
    auto directory = TRY(open_report_directory(m_directory));
    remove_reports_older_than(directory, earliest_time);
    remove_orphaned_websites(directory);
    if (auto seen_directory = TRY(open_seen_directory_if_exists(directory)); seen_directory.has_value())
        remove_reports_older_than(*seen_directory, earliest_time);
    return {};
}

ErrorOr<void> CrashReportStore::remove_expired_reports(UnixDateTime now) const
{
    return remove_reports(now - maximum_unsent_report_age);
}

ErrorOr<void> CrashReportStore::mark_seen(ByteString const& name) const
{
    if (!is_saved_report_name(name))
        return Error::from_string_literal("Invalid crash report name");
    auto directory = TRY(open_report_directory(m_directory));
    auto seen_directory = TRY(open_seen_directory(directory));
    TRY(move_report(directory, seen_directory, name));
    remove_website(directory, name);
    apply_retention(seen_directory, name, retained_report_count);
    return {};
}

ErrorOr<void> CrashReportStore::save_website(ByteString const& name, StringView website) const
{
    if (!is_saved_report_name(name))
        return Error::from_string_literal("Invalid crash report name");
    auto directory = TRY(open_report_directory(m_directory));
    auto file = TRY(directory.open(website_file_name(name), Core::File::OpenMode::Write | Core::File::OpenMode::Truncate | Core::File::OpenMode::NoFollow, 0600));
    TRY(file->write_until_depleted(website.bytes()));
    return {};
}

Optional<String> CrashReportStore::website(ByteString const& name) const
{
    if (!is_saved_report_name(name))
        return {};
    auto directory = open_report_directory(m_directory);
    if (directory.is_error())
        return {};
    auto contents = read_owned_file(directory.value(), website_file_name(name));
    if (contents.is_error() || contents.value().is_empty())
        return {};
    return String::from_utf8_with_replacement_character(contents.value().view());
}

ErrorOr<void> CrashReportStore::remove_websites_saved_since(UnixDateTime since) const
{
    auto directory = TRY(open_report_directory(m_directory));
    Optional<Error> removal_error;
    bool removed_any = false;
    Core::DirIterator iterator(directory.path().string(), Core::DirIterator::SkipDots);
    while (iterator.has_next()) {
        auto name = iterator.next_path();
        if (!name.ends_with(website_suffix))
            continue;
        auto status = owned_regular_file_at(directory, name);
        if (!status.has_value() || status->modified < since)
            continue;
        auto result = remove_file_at(directory, name);
        if (!result.is_error())
            removed_any = true;
        else if (result.error().code() != ENOENT && !removal_error.has_value())
            removal_error = result.release_error();
    }
    if (removed_any)
        TRY(sync_directory(directory));
    if (removal_error.has_value())
        return removal_error.release_value();
    if (iterator.has_error())
        return iterator.error();
    return {};
}

ErrorOr<void> CrashReportStore::remove_all_reports() const
{
    return remove_reports({});
}

ErrorOr<void> CrashReportStore::remove_report(ByteString const& name) const
{
    if (!is_saved_report_name(name))
        return Error::from_string_literal("Invalid crash report name");
    auto remove_from = [&name](Core::Directory const& from) -> ErrorOr<void> {
        if (auto result = remove_file_at(from, name); result.is_error()) {
            if (result.error().code() == ENOENT)
                return {};
            return result.release_error();
        }
        // The removal is only durable once the directory is, or a removed report could be offered again.
        return sync_directory(from);
    };

    auto directory = TRY(open_report_directory(m_directory));
    TRY(remove_from(directory));
    remove_website(directory, name);
    if (auto seen_directory = TRY(open_seen_directory_if_exists(directory)); seen_directory.has_value())
        TRY(remove_from(*seen_directory));
    return {};
}

// Writes report text under a name derived from the time of the crash and returns that name.
ErrorOr<ByteString> CrashReportStore::store_report(ProcessType process_type, StringView text, UnixDateTime crashed_at) const
{
    if (!is_reportable_crash_time(crashed_at))
        return Error::from_string_literal("The time of the crash cannot name a report");
    auto directory = TRY(open_report_directory(m_directory));

    auto timestamp = crashed_at.to_byte_string("%Y-%m-%dT%H-%M-%SZ"sv, UnixDateTime::LocalTime::No);
    auto prefix = ByteString::formatted("{}-{}-", timestamp, process_name_from_type(process_type));
    ByteString name;
    auto report = TRY(create_unique_file(directory, prefix, ".txt"sv, name));

    ArmedScopeGuard remove_incomplete_report = [&] { (void)remove_file_at(directory, name); };
    TRY(report->write_until_depleted(text.bytes()));

    // A report recovered at a later launch still gets the time of its crash, which is what a report's age is based on.
    TRY(finish_report_file(*report, crashed_at));
    // The new name is only durable once the directory holding it is.
    TRY(sync_directory(directory));
    remove_incomplete_report.disarm();
    // Nothing else bounds the reports waiting for an answer, and a crash loop can save them faster than anyone looks.
    apply_retention(directory, name, maximum_waiting_report_count);
    return name;
}

static Optional<ReportHeader> read_report_header(Core::File& file)
{
    ReportHeader header {};
    if (file.seek(0, SeekMode::SetPosition).is_error() || file.read_until_filled({ &header, sizeof(header) }).is_error()
        || header.magic != report_magic)
        return {};
    return header;
}

// Format the signal-safe records left by browsers that are no longer running. A report keeps the
// time of the crash, which may be much earlier than the launch that recovers it.
ErrorOr<size_t> CrashReportStore::recover_pending_reports() const
{
    auto directory = TRY(open_report_directory(m_directory));
    size_t recovered_count = 0;

    Core::DirIterator iterator(directory.path().string(), Core::DirIterator::SkipDots);
    while (iterator.has_next()) {
        auto name = iterator.next_path();
        if (!name.starts_with(pending_prefix) || !name.ends_with(pending_suffix))
            continue;

        auto file = directory.open(name,
            Core::File::OpenMode::ReadWrite | Core::File::OpenMode::DontCreate | Core::File::OpenMode::NoFollow);
        if (file.is_error())
            continue;

        // A running browser holds this lock for its lifetime, so taking it means the owner is gone.
        // Process IDs are recycled, which makes them an unreliable way to tell.
        if (auto locked = file.value()->try_lock_until_closed(); locked.is_error() || !locked.value())
            continue;

        auto status = owned_regular_file(*file.value());
        if (!status.has_value())
            continue;

        auto header = read_report_header(*file.value());
        auto exit_status = header.has_value() ? CrashReport::exit_status_of_recorded_crash(*header) : Optional<int> {};
        if (!exit_status.has_value()) {
            (void)remove_file_at(directory, name);
            continue;
        }

        // The file was last written as the browser died, so this is when the crash happened, which
        // can be much earlier than the launch that recovers it.
        CrashReport recovered(file.release_value(), ProcessType::Browser);
        if (auto result = recovered.save(*exit_status, m_directory, status->modified); result.is_error()) {
            warnln("Could not recover Browser crash report: {}", result.error());
            continue;
        }
        (void)remove_file_at(directory, name);
        ++recovered_count;
    }
    return recovered_count;
}

static void remove_clean_browser_report()
{
    if (!s_browser_pending_path->is_empty())
        remove_path(*s_browser_pending_path);
}

ErrorOr<void> CrashReportStore::initialize_browser_crash_handler()
{
    auto directory = TRY(open_report_directory(m_directory));

    // A browser cannot format its own fatal signal, so earlier ones are recovered before this
    // process installs a handler of its own. One unreadable file must not prevent that.
    if (auto result = recover_pending_reports(); result.is_error())
        warnln("Could not recover browser crash reports: {}", result.error());
    if (auto result = remove_expired_reports(); result.is_error())
        warnln("Could not remove expired crash reports: {}", result.error());

    ByteString pending_name;
    auto file = TRY(create_unique_file(directory, pending_prefix, pending_suffix, pending_name));
    *s_browser_pending_path = directory.path().append(pending_name).string();

    // Held until this process exits. Recovery takes it to tell a crashed browser from a live one.
    if (!TRY(file->try_lock_until_closed()))
        return Error::from_string_literal("Could not lock the browser crash record");

    *s_browser_crash_report = make<CrashReport>(move(file), ProcessType::Browser);
    if (auto result = (*s_browser_crash_report)->record_build_description(CrashReport::describe_current_build(ProcessType::Browser)); result.is_error())
        warnln("Could not record the build for Browser crash reports: {}", result.error());
    TRY(Core::CrashHandler::initialize((*s_browser_crash_report)->handle()));
    if (atexit(remove_clean_browser_report) != 0)
        return Error::from_string_literal("Could not register browser crash report cleanup");
    return {};
}

ErrorOr<void> CrashReportStore::show_directory() const
{
    TRY(open_report_directory(m_directory));
    return open_with_system_handler(m_directory);
}

}
