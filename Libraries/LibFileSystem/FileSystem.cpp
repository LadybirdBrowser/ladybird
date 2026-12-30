/*
 * Copyright (c) 2018-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Cameron Youell <cameronyouell@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/LexicalPath.h>
#include <AK/ScopeGuard.h>
#include <LibCore/DirIterator.h>
#include <LibCore/File.h>
#include <LibCore/System.h>
#include <LibFileSystem/FileSystem.h>

#if defined(AK_OS_WINDOWS)
#    include <direct.h>

#    include <AK/Windows.h>
#else
#    include <dirent.h>
#    include <fcntl.h>
#    include <sys/statvfs.h>

#    if !defined(AK_OS_IOS) && defined(AK_OS_BSD_GENERIC)
#        include <sys/disk.h>
#    elif defined(AK_OS_LINUX)
#        include <fcntl.h>
#        include <linux/fs.h>
#        include <sys/syscall.h>
#        include <unistd.h>
#    endif
#    if defined(AK_OS_MACOS)
#        include <copyfile.h>
#        include <stdio.h>
#    endif
#endif

// On Linux distros that use glibc `basename` is defined as a macro that expands to `__xpg_basename`, so we undefine it
#if defined(AK_OS_LINUX) && defined(basename)
#    undef basename
#endif

namespace FileSystem {

static ErrorOr<struct stat> stat_path(StringView path)
{
    return Core::File::stat(path);
}

#ifndef AK_OS_WINDOWS
static ErrorOr<struct stat> stat_fd(int fd)
{
    return Core::File::fstat(fd);
}
#endif

// LibFileSystem is the portable home for path operations, so it is the one place
// (outside LibCore's own backends) still allowed to reach for platform primitives.
// On Windows these forward to the CRT for now.
// FIXME: Nativize the Windows half (DeleteFileW etc.) and map both platforms'
//        errors into a portable taxonomy.
#ifdef AK_OS_WINDOWS
static ErrorOr<void> remove_file(StringView path)
{
    auto wide_path = TRY(to_wide_string(path));
    if (::_wunlink(wide_path.data()) == 0)
        return {};
    auto error = errno;
    if (error != EACCES)
        return Error::from_syscall("unlink"sv, error);

    auto attributes = GetFileAttributesW(wide_path.data());
    if (attributes == INVALID_FILE_ATTRIBUTES || !(attributes & FILE_ATTRIBUTE_READONLY) || (attributes & FILE_ATTRIBUTE_REPARSE_POINT)
        || !SetFileAttributesW(wide_path.data(), attributes & ~FILE_ATTRIBUTE_READONLY))
        return Error::from_syscall("unlink"sv, error);
    if (::_wunlink(wide_path.data()) == 0)
        return {};
    error = errno;
    SetFileAttributesW(wide_path.data(), attributes);
    return Error::from_syscall("unlink"sv, error);
}

ErrorOr<void> remove_directory(StringView path)
{
    auto wide_path = TRY(to_wide_string(path));
    if (::_wrmdir(wide_path.data()) < 0)
        return Error::from_syscall("rmdir"sv, errno);
    return {};
}
#else
static ErrorOr<void> remove_file(StringView path)
{
    return Core::System::unlink(path);
}

ErrorOr<void> remove_directory(StringView path)
{
    return Core::System::rmdir(path);
}
#endif

ErrorOr<ByteString> current_working_directory()
{
    return Core::System::getcwd();
}

ErrorOr<ByteString> absolute_path(StringView path)
{
#ifndef AK_OS_WINDOWS
    if (exists(path))
        return real_path(path);
#endif

    if (LexicalPath::is_absolute_path(path))
        return LexicalPath::canonicalized_path(path);

    auto working_directory = TRY(current_working_directory());
    return LexicalPath::absolute_path(working_directory, path);
}

#ifndef AK_OS_WINDOWS
ErrorOr<ByteString> real_path(StringView path)
{
    ByteString dep_path = path;
    char* real_path = realpath(dep_path.characters(), nullptr);
    ScopeGuard free_path = [real_path]() { free(real_path); };

    if (!real_path)
        return Error::from_syscall("realpath"sv, errno);

    return ByteString { real_path, strlen(real_path) };
}
#else
// NOTE: real_path on Windows does not resolve symlinks
ErrorOr<ByteString> real_path(StringView path)
{
    return absolute_path(path);
}
#endif

bool exists(StringView path)
{
    return !stat_path(path).is_error();
}

#ifndef AK_OS_WINDOWS
bool exists(int fd)
{
    return !stat_fd(fd).is_error();
}
#endif

bool is_regular_file(StringView path)
{
    auto st_or_error = stat_path(path);
    if (st_or_error.is_error())
        return false;
    auto st = st_or_error.release_value();
    return S_ISREG(st.st_mode);
}

#ifndef AK_OS_WINDOWS
bool is_regular_file(int fd)
{
    auto st_or_error = stat_fd(fd);
    if (st_or_error.is_error())
        return false;
    auto st = st_or_error.release_value();
    return S_ISREG(st.st_mode);
}
#endif

bool is_directory(StringView path)
{
    auto st_or_error = stat_path(path);
    if (st_or_error.is_error())
        return false;
    auto st = st_or_error.release_value();
    return S_ISDIR(st.st_mode);
}

#ifndef AK_OS_WINDOWS
bool is_directory(int fd)
{
    auto st_or_error = stat_fd(fd);
    if (st_or_error.is_error())
        return false;
    auto st = st_or_error.release_value();
    return S_ISDIR(st.st_mode);
}
#endif

#ifdef AK_OS_WINDOWS
bool is_link(StringView path)
{
    auto wide_path = to_wide_string(path);
    if (wide_path.is_error())
        return false;
    auto attr = GetFileAttributesW(wide_path.value().data());
    if (attr == INVALID_FILE_ATTRIBUTES)
        return false;
    return attr & FILE_ATTRIBUTE_REPARSE_POINT;
}
#else
bool is_link(StringView path)
{
    auto st_or_error = Core::System::lstat(path);
    if (st_or_error.is_error())
        return false;
    auto st = st_or_error.release_value();
    return S_ISLNK(st.st_mode);
}

bool is_link(int fd)
{
    auto st_or_error = Core::System::fstat(fd);
    if (st_or_error.is_error())
        return false;
    auto st = st_or_error.release_value();
    return S_ISLNK(st.st_mode);
}

ErrorOr<void> copy_file(StringView destination_path, StringView source_path, struct stat const& source_stat, Core::File& source, PreserveMode preserve_mode)
{
    auto destination_or_error = Core::File::open(destination_path, Core::File::OpenMode::Write, 0666);
    if (destination_or_error.is_error()) {
        if (destination_or_error.error().code() != EISDIR)
            return destination_or_error.release_error();

        auto destination_dir_path = ByteString::formatted("{}/{}", destination_path, LexicalPath::basename(source_path));
        destination_or_error = TRY(Core::File::open(destination_dir_path, Core::File::OpenMode::Write, 0666));
    }
    auto destination = destination_or_error.release_value();

    if (source_stat.st_size > 0)
        TRY(destination->truncate(source_stat.st_size));

    Array<u8, 64 * KiB> buffer;
    while (true) {
        auto bytes = TRY(source.read_some(buffer));
        if (bytes.is_empty())
            break;
        TRY(destination->write_until_depleted(bytes));
    }

    auto my_umask = umask(0);
    umask(my_umask);
    // NOTE: We don't copy the set-uid and set-gid bits unless requested.
    if (!has_flag(preserve_mode, PreserveMode::Permissions))
        my_umask |= 06000;

    if (auto result = Core::System::fchmod(destination->fd(), source_stat.st_mode & ~my_umask); result.is_error())
        if (result.error().is_errno() && result.error().code() != ENOTSUP)
            return result.release_error();

    if (has_flag(preserve_mode, PreserveMode::Ownership))
        if (auto result = Core::System::fchown(destination->fd(), source_stat.st_uid, source_stat.st_gid); result.is_error())
            if (result.error().is_errno() && result.error().code() != ENOTSUP)
                return result.release_error();

    if (has_flag(preserve_mode, PreserveMode::Timestamps)) {
        struct timespec times[2] = {
#    if defined(AK_OS_MACOS) || defined(AK_OS_IOS)
            source_stat.st_atimespec,
            source_stat.st_mtimespec,
#    else
            source_stat.st_atim,
            source_stat.st_mtim,
#    endif
        };
        TRY(Core::System::utimensat(AT_FDCWD, destination_path, times, 0));
    }
    return {};
}

ErrorOr<void> move_file(StringView destination_path, StringView source_path, PreserveMode preserve_mode)
{
    auto maybe_error = Core::System::rename(source_path, destination_path);
    if (!maybe_error.is_error())
        return {};

    if (!maybe_error.error().is_errno() || maybe_error.error().code() != EXDEV)
        return maybe_error;

    auto source = TRY(Core::File::open(source_path, Core::File::OpenMode::Read));

    auto source_stat = TRY(Core::System::fstat(source->fd()));

    TRY(copy_file(destination_path, source_path, source_stat, *source, preserve_mode));

    return Core::System::unlink(source_path);
}

// Copies the file, with its permissions and, where the platform can, its extended attributes, to a destination that
// fails with EEXIST if a file is already there. The destination is private to the user until the copy is complete.
static ErrorOr<void> copy_to_new_file(StringView destination_path, StringView source_path)
{
    auto source = TRY(Core::File::open(source_path, Core::File::OpenMode::Read));
    auto source_stat = TRY(Core::System::fstat(source->fd()));
    auto destination = TRY(Core::File::open(destination_path, Core::File::OpenMode::Write | Core::File::OpenMode::MustBeNew, 0600));

    auto result = [&]() -> ErrorOr<void> {
#    if defined(AK_OS_MACOS)
        if (::fcopyfile(source->fd(), destination->fd(), nullptr, COPYFILE_DATA | COPYFILE_XATTR) < 0)
            return Error::from_syscall("fcopyfile"sv, errno);
#    else
        Array<u8, 64 * KiB> buffer;
        while (true) {
            auto bytes = TRY(source->read_some(buffer));
            if (bytes.is_empty())
                break;
            TRY(destination->write_until_depleted(bytes));
        }
#    endif
        return Core::System::fchmod(destination->fd(), source_stat.st_mode & 07777);
    }();

    // NB: A failed copy removes the file it created, but not another that has taken its place since.
    if (result.is_error()) {
        auto created = Core::System::fstat(destination->fd());
        auto at_destination = Core::System::lstat(destination_path);
        if (!created.is_error() && !at_destination.is_error()
            && created.value().st_dev == at_destination.value().st_dev && created.value().st_ino == at_destination.value().st_ino)
            (void)Core::System::unlink(destination_path);
    }
    return result;
}

ErrorOr<void> rename_without_replacing(StringView destination_path, StringView source_path)
{
    ByteString source { source_path };
    ByteString destination { destination_path };
#    if defined(AK_OS_MACOS)
    if (::renamex_np(source.characters(), destination.characters(), RENAME_EXCL) == 0)
        return {};
    if (errno != ENOTSUP)
        return Error::from_syscall("renamex_np"sv, errno);
#    elif defined(AK_OS_LINUX) && defined(SYS_renameat2)
    if (::syscall(SYS_renameat2, AT_FDCWD, source.characters(), AT_FDCWD, destination.characters(), RENAME_NOREPLACE) == 0)
        return {};
    if (errno != EINVAL && errno != ENOSYS)
        return Error::from_syscall("renameat2"sv, errno);
#    endif

    // NB: Linking fails when the destination exists, and is left for file systems that cannot rename without replacing.
    //     One that cannot link either gets a copy in a destination file created only if none exists.
    if (auto result = Core::System::link(source_path, destination_path); result.is_error()) {
        if (result.error().is_errno() && result.error().code() == EEXIST)
            return result.release_error();
        TRY(copy_to_new_file(destination_path, source_path));
    }

    // NB: The file is at its destination now, and a source left behind is only an extra copy of it.
    (void)Core::System::unlink(source_path);
    return {};
}

#endif // !AK_OS_WINDOWS

#ifdef AK_OS_WINDOWS
static constexpr auto FILE_RENAME_INFO_EX_CLASS = static_cast<FILE_INFO_BY_HANDLE_CLASS>(22);

static bool rename_replacing_open_destination(Vector<wchar_t> const& wide_destination_path, Vector<wchar_t> const& wide_source_path)
{
    auto source = Core::Handle::adopt(CreateFileW(
        wide_source_path.data(),
        DELETE | SYNCHRONIZE,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        nullptr,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
        nullptr));
    if (!source.is_valid())
        return false;

    auto destination_name_size = (wide_destination_path.size() - 1) * sizeof(wchar_t);
    Vector<u8> rename_information;
    if (rename_information.try_resize(offsetof(FILE_RENAME_INFO, FileName) + destination_name_size + sizeof(wchar_t)).is_error())
        return false;
    auto& information = *reinterpret_cast<FILE_RENAME_INFO*>(rename_information.data());
    information.Flags = FILE_RENAME_FLAG_REPLACE_IF_EXISTS | FILE_RENAME_FLAG_POSIX_SEMANTICS;
    information.RootDirectory = nullptr;
    information.FileNameLength = static_cast<DWORD>(destination_name_size);
    memcpy(information.FileName, wide_destination_path.data(), destination_name_size + sizeof(wchar_t));
    return SetFileInformationByHandle(source.native(), FILE_RENAME_INFO_EX_CLASS, &information, static_cast<DWORD>(rename_information.size()));
}

ErrorOr<void> move_file(StringView destination_path, StringView source_path, PreserveMode)
{
    // NOTE: Unlike POSIX rename(), MoveFileExW is not guaranteed to replace an existing
    //       destination atomically. MOVEFILE_COPY_ALLOWED provides the cross-volume
    //       copy-and-delete fallback that the POSIX implementation does by hand.
    auto wide_source_path = TRY(to_wide_string(source_path));
    auto wide_destination_path = TRY(to_wide_string(destination_path));
    if (rename_replacing_open_destination(wide_destination_path, wide_source_path))
        return {};
    if (!MoveFileExW(wide_source_path.data(), wide_destination_path.data(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_COPY_ALLOWED))
        return Error::from_windows_error();
    return {};
}

ErrorOr<void> rename_without_replacing(StringView destination_path, StringView source_path)
{
    auto wide_source_path = TRY(to_wide_string(source_path));
    auto wide_destination_path = TRY(to_wide_string(destination_path));
    if (MoveFileExW(wide_source_path.data(), wide_destination_path.data(), 0))
        return {};
    auto error = GetLastError();
    if (error == ERROR_ALREADY_EXISTS || error == ERROR_FILE_EXISTS)
        return Error::from_errno(EEXIST);
    return Error::from_windows_error(error);
}
#endif

#ifdef AK_OS_WINDOWS
ErrorOr<void> remove(StringView path, RecursionMode mode)
{
    if (mode == RecursionMode::Allowed && is_directory(path)) {
        // NB: Removing a reparse point (a directory link or junction) removes only the link, so never descend into one.
        // FIXME: Walk with directory handles so that a directory swapped for a reparse point mid-walk is not followed.
        if (!is_link(path)) {
            auto di = Core::DirIterator(path, Core::DirIterator::SkipParentAndBaseDir);
            if (di.has_error())
                return di.error();

            while (di.has_next())
                TRY(remove(di.next_full_path(), RecursionMode::Allowed));
        }

        TRY(remove_directory(path));
    } else {
        TRY(remove_file(path));
    }

    return {};
}
#else
// NB: A trailing slash makes lstat() and open() resolve a final symbolic link, so it is dropped. "/" stays as it is.
static StringView without_trailing_slashes(StringView path)
{
    while (path.length() > 1 && path.ends_with('/'))
        path = path.substring_view(0, path.length() - 1);
    return path;
}

static ErrorOr<void> list_entry_names(int directory_fd, Vector<ByteString>& names)
{
    auto listing_fd = TRY(Core::System::dup(directory_fd));
    auto* directory = ::fdopendir(listing_fd);
    if (!directory) {
        auto error = errno;
        (void)Core::System::close(listing_fd);
        return Error::from_syscall("fdopendir"sv, error);
    }
    ScopeGuard close_directory = [&] { ::closedir(directory); };

    while (true) {
        errno = 0;
        auto* entry = ::readdir(directory);
        if (!entry) {
            if (errno != 0)
                return Error::from_syscall("readdir"sv, errno);
            return {};
        }
        StringView name { entry->d_name, strlen(entry->d_name) };
        if (name == "."sv || name == ".."sv)
            continue;
        names.append(name);
    }
}

static ErrorOr<void> for_each_entry_at(int directory_fd, EntryCallback const& callback, UnreadableEntries unreadable_entries)
{
    auto skips = unreadable_entries == UnreadableEntries::Skip;
    Vector<ByteString> names;
    if (auto result = list_entry_names(directory_fd, names); result.is_error() && !skips)
        return result.release_error();

    for (auto const& name : names) {
        auto st = Core::System::fstatat(directory_fd, name, AT_SYMLINK_NOFOLLOW);
        if (st.is_error()) {
            if (skips)
                continue;
            return st.release_error();
        }
        if (S_ISDIR(st.value().st_mode)) {
            auto child_fd = ::openat(directory_fd, name.characters(), O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
            if (child_fd < 0 && !skips)
                return Error::from_syscall("openat"sv, errno);
            if (child_fd >= 0) {
                ScopeGuard close_child = [&] { (void)Core::System::close(child_fd); };
                TRY(for_each_entry_at(child_fd, callback, unreadable_entries));
            }
        }
        TRY(callback(directory_fd, name, st.value()));
    }
    return {};
}

ErrorOr<void> for_each_entry_without_following_links(StringView path, EntryCallback const& callback, UnreadableEntries unreadable_entries)
{
    path = without_trailing_slashes(path);
    auto st = TRY(Core::System::lstat(path));
    if (!S_ISDIR(st.st_mode))
        return Error::from_errno(ENOTDIR);

    auto directory_fd = TRY(Core::System::open(path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC));
    ScopeGuard close_directory = [&] { (void)Core::System::close(directory_fd); };
    auto opened_st = TRY(Core::System::fstat(directory_fd));
    if (opened_st.st_dev != st.st_dev || opened_st.st_ino != st.st_ino)
        return Error::from_errno(ENOTDIR);

    return for_each_entry_at(directory_fd, callback, unreadable_entries);
}

// Symbolic links are removed as links and never followed, neither at the top-level path nor anywhere below it.
ErrorOr<void> remove(StringView path, RecursionMode mode)
{
    path = without_trailing_slashes(path);
    if (mode == RecursionMode::Allowed) {
        auto st = Core::System::lstat(path);
        if (!st.is_error() && S_ISDIR(st.value().st_mode)) {
            TRY(for_each_entry_without_following_links(path, [](int parent_fd, StringView name, struct stat const& st) -> ErrorOr<void> {
                ByteString name_string = name;
                if (::unlinkat(parent_fd, name_string.characters(), S_ISDIR(st.st_mode) ? AT_REMOVEDIR : 0) < 0)
                    return Error::from_syscall("unlinkat"sv, errno);
                return {};
            }));
            return remove_directory(path);
        }
    }

    return remove_file(path);
}
#endif

#ifdef AK_OS_WINDOWS
ErrorOr<u64> size_from_stat(StringView path)
{
    auto wide_path = TRY(to_wide_string(path));
    WIN32_FILE_ATTRIBUTE_DATA attribute_data {};
    if (!GetFileAttributesExW(wide_path.data(), GetFileExInfoStandard, &attribute_data))
        return Error::from_windows_error();
    return (static_cast<u64>(attribute_data.nFileSizeHigh) << 32) | attribute_data.nFileSizeLow;
}

ErrorOr<void> set_modification_time(StringView path, UnixDateTime time)
{
    auto wide_path = TRY(to_wide_string(path));
    auto file = Core::Handle::adopt(CreateFileW(
        wide_path.data(),
        FILE_WRITE_ATTRIBUTES,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        nullptr,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS,
        nullptr));
    if (!file.is_valid())
        return Error::from_windows_error();

    return set_modification_time(file, time);
}

ErrorOr<void> set_modification_time(Core::Handle const& file, UnixDateTime time)
{
    static constexpr i64 HUNDREDS_OF_NANOSECONDS_FROM_1601_TO_UNIX_EPOCH = 116'444'736'000'000'000;
    auto hundreds_of_nanoseconds = static_cast<u64>(time.nanoseconds_since_epoch() / 100 + HUNDREDS_OF_NANOSECONDS_FROM_1601_TO_UNIX_EPOCH);
    FILETIME modification_time {
        .dwLowDateTime = static_cast<DWORD>(hundreds_of_nanoseconds),
        .dwHighDateTime = static_cast<DWORD>(hundreds_of_nanoseconds >> 32),
    };
    if (!SetFileTime(file.native(), nullptr, nullptr, &modification_time))
        return Error::from_windows_error();
    return {};
}
#else
ErrorOr<u64> size_from_stat(StringView path)
{
    auto st = TRY(stat_path(path));
    return static_cast<u64>(st.st_size);
}

ErrorOr<void> set_modification_time(StringView path, UnixDateTime time)
{
    struct timespec const times[2] = {
        { .tv_sec = 0, .tv_nsec = UTIME_OMIT },
        time.to_timespec(),
    };
    return Core::System::utimensat(AT_FDCWD, path, times, 0);
}

ErrorOr<void> set_modification_time(Core::Handle const& file, UnixDateTime time)
{
    struct timespec const times[2] = {
        { .tv_sec = 0, .tv_nsec = UTIME_OMIT },
        time.to_timespec(),
    };
    if (futimens(file.fd(), times) < 0)
        return Error::from_errno(errno);
    return {};
}
#endif

ErrorOr<DiskSpace> compute_disk_space(LexicalPath const& path)
{
#if defined(AK_OS_WINDOWS)
    ULARGE_INTEGER free_bytes;
    ULARGE_INTEGER total_bytes;

    auto wide_path = TRY(to_wide_string(path.string()));
    if (!GetDiskFreeSpaceExW(wide_path.data(), &free_bytes, &total_bytes, nullptr))
        return Error::from_windows_error();

    return DiskSpace {
        .free_bytes = free_bytes.QuadPart,
        .total_bytes = total_bytes.QuadPart,
    };
#else
    struct statvfs stats {};

    if (::statvfs(path.string().characters(), &stats) != 0)
        return Error::from_syscall("statvfs"sv, errno);

    return DiskSpace {
        .free_bytes = stats.f_bavail * stats.f_frsize,
        .total_bytes = stats.f_blocks * stats.f_frsize,
    };
#endif
}

}
