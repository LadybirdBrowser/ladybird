/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/AccessBroker.h>
#include <LibCore/File.h>

#include <AK/Windows.h>

namespace Core {

// Maps the CreateFileW/GetFileAttributesExW failures that Windows-reachable callers
// match on into errno space.
// FIXME: Replace ad-hoc errno matching with a portable error taxonomy.
static Error open_error_from_windows_error()
{
    auto error = GetLastError();
    switch (error) {
    case ERROR_FILE_NOT_FOUND:
    case ERROR_PATH_NOT_FOUND:
    case ERROR_INVALID_NAME:
        return Error::from_errno(ENOENT);
    case ERROR_ACCESS_DENIED:
        return Error::from_errno(EACCES);
    case ERROR_FILE_EXISTS:
    case ERROR_ALREADY_EXISTS:
        return Error::from_errno(EEXIST);
    default:
        return Error::from_windows_error(error);
    }
}

ErrorOr<void> File::open_path(StringView filename, mode_t)
{
    VERIFY(!m_handle.is_valid());

    // NOTE: Windows files have no POSIX permission bits, so the mode argument is ignored
    //       instead of being approximated.

    if (has_flag(m_mode, OpenMode::Nonblocking)) {
        dbgln("Core::File::OpenMode::Nonblocking is not implemented on Windows");
        VERIFY_NOT_REACHED();
    }

    DWORD desired_access = 0;
    if (has_flag(m_mode, OpenMode::Read))
        desired_access |= GENERIC_READ;
    if (has_flag(m_mode, OpenMode::Write)) {
        // FILE_APPEND_DATA without FILE_WRITE_DATA makes WriteFile() always append,
        // which matches POSIX O_APPEND semantics.
        if (has_flag(m_mode, OpenMode::Append))
            desired_access |= FILE_APPEND_DATA | SYNCHRONIZE;
        else
            desired_access |= GENERIC_WRITE;
    }

    // Mirror the POSIX backend's flag policy: write modes create unless DontCreate,
    // write-only implies truncation unless appending or exclusive.
    bool const may_create = has_flag(m_mode, OpenMode::Write) && !has_flag(m_mode, OpenMode::DontCreate);
    bool should_truncate = has_flag(m_mode, OpenMode::Truncate);
    if (!has_flag(m_mode, OpenMode::ReadWrite) && has_flag(m_mode, OpenMode::Write) && !has_any_flag(m_mode, OpenMode::Append | OpenMode::MustBeNew))
        should_truncate = true;
    bool const no_follow = has_flag(m_mode, OpenMode::NoFollow);

    // When NoFollow is requested, defer truncation until after checking whether the
    // opened handle refers to a reparse point.
    DWORD creation_disposition;
    if (has_flag(m_mode, OpenMode::MustBeNew) && may_create)
        creation_disposition = CREATE_NEW;
    else if (may_create)
        creation_disposition = should_truncate && !no_follow ? CREATE_ALWAYS : OPEN_ALWAYS;
    else
        creation_disposition = should_truncate && !no_follow ? TRUNCATE_EXISTING : OPEN_EXISTING;

    SECURITY_ATTRIBUTES security_attributes = {};
    security_attributes.nLength = sizeof(security_attributes);
    security_attributes.bInheritHandle = has_flag(m_mode, OpenMode::KeepOnExec);

    auto wide_filename = TRY(to_wide_string(filename));

    // Share as permissively as POSIX opens do. FILE_FLAG_BACKUP_SEMANTICS allows opening
    // directories, which Core::Directory and the file:// directory listing depend on.
    DWORD flags_and_attributes = FILE_ATTRIBUTE_NORMAL | FILE_FLAG_BACKUP_SEMANTICS;
    if (no_follow)
        flags_and_attributes |= FILE_FLAG_OPEN_REPARSE_POINT;

    HANDLE handle = CreateFileW(
        wide_filename.data(),
        desired_access,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        &security_attributes,
        creation_disposition,
        flags_and_attributes,
        nullptr);
    if (handle == INVALID_HANDLE_VALUE) {
        auto error = GetLastError();
        // A process in a sandbox may be kept from opening anything by name. It has the process that launched it open
        // what it may still read, which is never something to write to. That process opens what the path leads to, so
        // it is not asked where a link must not be followed.
        auto* broker = AccessBroker::the();
        if (error != ERROR_ACCESS_DENIED || !broker || has_flag(m_mode, OpenMode::Write) || no_follow) {
            SetLastError(error);
            return open_error_from_windows_error();
        }
        m_handle = TRY(broker->open_file(filename, AccessBroker::File::Contents));
        if (security_attributes.bInheritHandle)
            SetHandleInformation(m_handle.native(), HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT);
        return {};
    }

    m_handle = Handle::adopt(handle);

    if (no_follow) {
        BY_HANDLE_FILE_INFORMATION file_information = {};
        if (!GetFileInformationByHandle(handle, &file_information)) {
            auto error = Error::from_windows_error();
            close();
            return error;
        }
        if (file_information.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) {
            close();
            return Error::from_string_literal("Core::File: Refusing to follow a symbolic link");
        }

        if (should_truncate)
            TRY(truncate(0));
    }

    return {};
}

// A pipe's read end that this process reads is overlapped (see System::pipe2()), so it can only be read with an
// OVERLAPPED of its own, waited for to read the way POSIX read() does.
static DWORD read_overlapped(HANDLE handle, HANDLE event, Bytes buffer, DWORD& n_read)
{
    OVERLAPPED overlapped {};
    overlapped.hEvent = event;

    DWORD error = ERROR_SUCCESS;
    if (!ReadFile(handle, buffer.data(), buffer.size(), &n_read, &overlapped)) {
        error = GetLastError();
        if (error == ERROR_IO_PENDING)
            error = GetOverlappedResult(handle, &overlapped, &n_read, TRUE) ? ERROR_SUCCESS : GetLastError();
    }
    return error;
}

ErrorOr<Bytes> File::read_some(Bytes buffer)
{
    if (!has_flag(m_mode, OpenMode::Read)) {
        // NOTE: The POSIX backend also refuses reads on write-only files without a syscall.
        return Error::from_errno(EBADF);
    }

    DWORD n_read = 0;
    DWORD error = ERROR_SUCCESS;
    if (m_handle.is_overlapped()) {
        if (!m_overlapped_read_event.is_valid()) {
            auto* event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
            if (!event)
                return Error::from_windows_error();
            m_overlapped_read_event = Handle::adopt(event);
        }
        error = read_overlapped(m_handle.native(), m_overlapped_read_event.native(), buffer, n_read);
    } else if (!ReadFile(m_handle.native(), buffer.data(), buffer.size(), &n_read, nullptr)) {
        error = GetLastError();
    }
    if (error != ERROR_SUCCESS) {
        // Reading a pipe whose write end has closed fails with ERROR_BROKEN_PIPE once
        // drained; POSIX read() reports that (and end-of-file) as reading 0 bytes.
        if (error != ERROR_BROKEN_PIPE && error != ERROR_HANDLE_EOF)
            return Error::from_windows_error(error);
        n_read = 0;
    }
    m_last_read_was_eof = n_read == 0;
    m_file_offset += n_read;
    return buffer.trim(n_read);
}

ErrorOr<Bytes> File::read_some_at(Bytes buffer, u64 offset)
{
    if (!has_flag(m_mode, OpenMode::Read))
        return Error::from_errno(EBADF);
    if (m_handle.is_overlapped())
        return Error::from_errno(EINVAL);

    // ReadFile() on a handle opened for synchronous I/O reads at the offset that the OVERLAPPED gives, returns once it
    // has, and moves the file pointer past what it read, which is then put back where it was. A duplicated handle,
    // such as one that came from another process, shares its file pointer, which a positional read moves meanwhile.
    LARGE_INTEGER file_pointer {};
    if (!SetFilePointerEx(m_handle.native(), { .QuadPart = 0 }, &file_pointer, FILE_CURRENT))
        return Error::from_windows_error();

    OVERLAPPED overlapped {};
    overlapped.Offset = static_cast<DWORD>(offset);
    overlapped.OffsetHigh = static_cast<DWORD>(offset >> 32);
    auto length = static_cast<DWORD>(min<size_t>(buffer.size(), NumericLimits<DWORD>::max()));

    DWORD n_read = 0;
    DWORD error = ERROR_SUCCESS;
    if (!ReadFile(m_handle.native(), buffer.data(), length, &n_read, &overlapped))
        error = GetLastError();
    if (!SetFilePointerEx(m_handle.native(), file_pointer, nullptr, FILE_BEGIN))
        return Error::from_windows_error();
    if (error != ERROR_SUCCESS) {
        if (error != ERROR_HANDLE_EOF)
            return Error::from_windows_error(error);
        n_read = 0;
    }
    return buffer.trim(n_read);
}

ErrorOr<size_t> File::write_some(ReadonlyBytes buffer)
{
    if (!has_flag(m_mode, OpenMode::Write)) {
        // NOTE: Same deal as Read.
        return Error::from_errno(EBADF);
    }

    DWORD n_written = 0;
    if (!WriteFile(m_handle.native(), buffer.data(), buffer.size(), &n_written, nullptr))
        return Error::from_windows_error();
    m_file_offset += n_written;
    return n_written;
}

ErrorOr<size_t> File::seek(i64 offset, SeekMode mode)
{
    DWORD move_method;
    switch (mode) {
    case SeekMode::SetPosition:
        move_method = FILE_BEGIN;
        break;
    case SeekMode::FromCurrentPosition:
        move_method = FILE_CURRENT;
        break;
    case SeekMode::FromEndPosition:
        move_method = FILE_END;
        break;
    default:
        VERIFY_NOT_REACHED();
    }

    LARGE_INTEGER new_pointer = {};
    if (!SetFilePointerEx(m_handle.native(), { .QuadPart = offset }, &new_pointer, move_method))
        return Error::from_windows_error();
    m_file_offset = new_pointer.QuadPart;
    m_last_read_was_eof = false;
    return m_file_offset;
}

ErrorOr<void> File::truncate(size_t length)
{
    if (length > static_cast<size_t>(NumericLimits<i64>::max()))
        return Error::from_string_literal("Length is larger than the maximum supported length");

    // Truncates or extends without moving the file pointer; like POSIX ftruncate(),
    // the caller-visible position is left unchanged (it may end up past EOF).
    FILE_END_OF_FILE_INFO end_of_file_info = {};
    end_of_file_info.EndOfFile.QuadPart = static_cast<LONGLONG>(length);
    if (!SetFileInformationByHandle(m_handle.native(), FileEndOfFileInfo, &end_of_file_info, sizeof(end_of_file_info)))
        return Error::from_windows_error();
    return {};
}

ErrorOr<struct stat> File::stat() const
{
    return fstat(m_handle);
}

ErrorOr<bool> File::try_lock_until_closed()
{
    OVERLAPPED byte_past_any_contents {};
    byte_past_any_contents.OffsetHigh = 0x80000000;
    if (LockFileEx(m_handle.native(), LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY, 0, 1, 0, &byte_past_any_contents))
        return true;
    if (GetLastError() == ERROR_LOCK_VIOLATION)
        return false;
    return Error::from_windows_error();
}

static struct stat stat_from_file_information(DWORD attributes, u64 file_size, FILETIME creation_time, FILETIME last_access_time, FILETIME last_write_time)
{
    struct stat st = {};
    if (attributes & FILE_ATTRIBUTE_DIRECTORY)
        st.st_mode = S_IFDIR | 0755;
    else
        st.st_mode = S_IFREG | ((attributes & FILE_ATTRIBUTE_READONLY) ? 0444 : 0644);
    st.st_size = static_cast<decltype(st.st_size)>(file_size);
    st.st_nlink = 1;
    st.st_atime = UnixDateTime::from_windows_file_time(last_access_time).seconds_since_epoch();
    st.st_mtime = UnixDateTime::from_windows_file_time(last_write_time).seconds_since_epoch();
    st.st_ctime = UnixDateTime::from_windows_file_time(creation_time).seconds_since_epoch();
    return st;
}

// FIXME: Unlike POSIX stat(), this doesn't follow symlinks (reparse points).
ErrorOr<struct stat> File::stat(StringView path)
{
    auto wide_path = TRY(to_wide_string(path));
    WIN32_FILE_ATTRIBUTE_DATA attribute_data = {};
    if (!GetFileAttributesExW(wide_path.data(), GetFileExInfoStandard, &attribute_data)) {
        auto error = GetLastError();
        // A process in a sandbox may be kept from asking about anything by name, and then it asks through a handle
        // that the process that launched it opens for it.
        auto* broker = AccessBroker::the();
        if (error != ERROR_ACCESS_DENIED || !broker) {
            SetLastError(error);
            return open_error_from_windows_error();
        }
        auto handle = TRY(broker->open_file(path, AccessBroker::File::Attributes));
        return fstat(handle);
    }

    return stat_from_file_information(
        attribute_data.dwFileAttributes,
        (static_cast<u64>(attribute_data.nFileSizeHigh) << 32) | attribute_data.nFileSizeLow,
        attribute_data.ftCreationTime,
        attribute_data.ftLastAccessTime,
        attribute_data.ftLastWriteTime);
}

static ErrorOr<struct stat> fstat_of_handle(HANDLE handle)
{
    BY_HANDLE_FILE_INFORMATION file_information = {};
    if (!GetFileInformationByHandle(handle, &file_information))
        return Error::from_windows_error();

    auto st = stat_from_file_information(
        file_information.dwFileAttributes,
        (static_cast<u64>(file_information.nFileSizeHigh) << 32) | file_information.nFileSizeLow,
        file_information.ftCreationTime,
        file_information.ftLastAccessTime,
        file_information.ftLastWriteTime);
    st.st_nlink = static_cast<decltype(st.st_nlink)>(file_information.nNumberOfLinks);
    st.st_dev = file_information.dwVolumeSerialNumber;
    return st;
}

ErrorOr<struct stat> File::fstat(Handle const& handle)
{
    return fstat_of_handle(handle.native());
}

ErrorOr<File::SizeAndModificationTime> File::size_and_modification_time(Handle const& handle)
{
    BY_HANDLE_FILE_INFORMATION file_information = {};
    if (!GetFileInformationByHandle(handle.native(), &file_information))
        return Error::from_windows_error();

    return SizeAndModificationTime {
        (static_cast<u64>(file_information.nFileSizeHigh) << 32) | file_information.nFileSizeLow,
        UnixDateTime::from_windows_file_time(file_information.ftLastWriteTime),
    };
}

}
