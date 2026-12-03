/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/CharacterTypes.h>
#include <AK/ScopeGuard.h>
#include <AK/Vector.h>
#include <LibSandbox/ReadablePathsWindows.h>

#include <AK/Windows.h>

namespace Sandbox {

namespace {

// A path in the encoding that the system takes, without a terminator.
using WidePath = Vector<wchar_t>;

class ReadablePaths final : public Core::ProcessFileAccess {
public:
    static ErrorOr<NonnullRefPtr<ReadablePaths>> create(Policy const&);

    virtual ErrorOr<Core::Handle> open(StringView path, Core::AccessBroker::File) const override;

private:
    struct AllowedPath {
        // The path of the policy, as it reads from the root of its drive or share.
        WidePath as_written;
        // What the system calls what is at that path, once every link on the way there is followed. This is empty if
        // nothing was there when the helper was launched.
        WidePath as_opened;
    };

    ReadablePaths() = default;

    // NB: Nothing changes these once the helper is launched, so any thread may read them.
    Vector<AllowedPath> m_allowed_paths;
};

}

static bool has_prefix(ReadonlySpan<wchar_t> path, wchar_t const* prefix)
{
    auto length = wcslen(prefix);
    return path.size() >= length && _wcsnicmp(path.data(), prefix, length) == 0;
}

static void remove_trailing_separators(WidePath& path)
{
    while (!path.is_empty() && path.last() == L'\\')
        path.take_last();
}

ErrorOr<Vector<wchar_t>> absolute_path(StringView path)
{
    auto wide_path = TRY(to_wide_string(path));

    // A path that the system is told to take literally is not resolved, so it is read without being told so.
    Vector<wchar_t> resolvable_path;
    ReadonlySpan<wchar_t> given_path { wide_path.data(), wide_path.size() - 1 };
    if (has_prefix(given_path, L"\\\\?\\UNC\\")) {
        TRY(resolvable_path.try_append(L'\\'));
        TRY(resolvable_path.try_append(given_path.data() + 7, given_path.size() - 7));
    } else if (has_prefix(given_path, L"\\\\?\\")) {
        // NB: Only what starts at a drive is the path of a file there. Read without what it begins with, anything else
        //     would be taken for a path from the current directory.
        auto rest = given_path.slice(4);
        auto starts_at_a_drive = rest.size() >= 3 && is_ascii_alpha(rest[0]) && rest[1] == L':' && rest[2] == L'\\';
        if (!starts_at_a_drive)
            return Error::from_errno(EACCES);
        TRY(resolvable_path.try_append(rest.data(), rest.size()));
    } else {
        TRY(resolvable_path.try_append(given_path.data(), given_path.size()));
    }
    TRY(resolvable_path.try_append(L'\0'));

    WidePath absolute_path;
    TRY(absolute_path.try_resize(MAX_PATH));
    for (;;) {
        auto length = GetFullPathNameW(resolvable_path.data(), static_cast<DWORD>(absolute_path.size()), absolute_path.data(), nullptr);
        if (length == 0)
            return Error::from_windows_error();
        if (length < absolute_path.size()) {
            absolute_path.shrink(length);
            break;
        }
        TRY(absolute_path.try_resize(length));
    }

    // What is left is on a drive ("C:\…") or on a share ("\\server\share\…"). Anything else names a device, and a
    // colon past the one of a drive names a stream of a file, which no policy speaks of.
    auto is_on_a_drive = absolute_path.size() >= 3 && is_ascii_alpha(absolute_path[0]) && absolute_path[1] == L':' && absolute_path[2] == L'\\';
    auto is_on_a_share = absolute_path.size() >= 3 && absolute_path[0] == L'\\' && absolute_path[1] == L'\\' && absolute_path[2] != L'?' && absolute_path[2] != L'.';
    if (!is_on_a_drive && !is_on_a_share)
        return Error::from_errno(EACCES);
    for (size_t i = 2; i < absolute_path.size(); ++i) {
        if (absolute_path[i] == L':')
            return Error::from_errno(EACCES);
    }
    return absolute_path;
}

// Opens what is at an absolute path, with the path taken as it is written. The system then reads no device or other
// special name into it, so what was compared is what is opened.
static ErrorOr<HANDLE> open_literally(WidePath const& absolute_path, DWORD access)
{
    Vector<wchar_t> literal_path;
    if (has_prefix(absolute_path.span(), L"\\\\")) {
        TRY(literal_path.try_append(L"\\\\?\\UNC\\", 8));
        TRY(literal_path.try_append(absolute_path.data() + 2, absolute_path.size() - 2));
    } else {
        TRY(literal_path.try_append(L"\\\\?\\", 4));
        TRY(literal_path.try_append(absolute_path.data(), absolute_path.size()));
    }
    TRY(literal_path.try_append(L'\0'));

    // NB: A directory is only opened with the flag that a backup program would give.
    auto* handle = CreateFileW(literal_path.data(), access, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, nullptr);
    if (handle != INVALID_HANDLE_VALUE)
        return handle;

    switch (auto error = GetLastError()) {
    case ERROR_FILE_NOT_FOUND:
    case ERROR_PATH_NOT_FOUND:
    case ERROR_INVALID_NAME:
    case ERROR_BAD_NETPATH:
    case ERROR_BAD_NET_NAME:
        return Error::from_errno(ENOENT);
    case ERROR_ACCESS_DENIED:
    // NB: A process can have the system keep it from following links that a user who is no administrator made.
    case ERROR_UNTRUSTED_MOUNT_POINT:
        return Error::from_errno(EACCES);
    default:
        return Error::from_windows_error(error);
    }
}

// What the system calls the file or directory that a handle is open on, whichever path it was opened by.
static ErrorOr<WidePath> final_path_of(HANDLE handle)
{
    WidePath final_path;
    TRY(final_path.try_resize(MAX_PATH));
    for (;;) {
        auto length = GetFinalPathNameByHandleW(handle, final_path.data(), static_cast<DWORD>(final_path.size()), FILE_NAME_NORMALIZED | VOLUME_NAME_NT);
        if (length == 0)
            return Error::from_windows_error();
        if (length < final_path.size()) {
            final_path.shrink(length);
            break;
        }
        TRY(final_path.try_resize(length));
    }
    remove_trailing_separators(final_path);
    return final_path;
}

// Whether a path names a directory or something under it. The directory is given without a separator at its end.
static bool is_at_or_under(WidePath const& path, WidePath const& directory)
{
    if (directory.is_empty() || path.size() < directory.size())
        return false;
    if (CompareStringOrdinal(path.data(), static_cast<int>(directory.size()), directory.data(), static_cast<int>(directory.size()), TRUE) != CSTR_EQUAL)
        return false;
    return path.size() == directory.size() || path[directory.size()] == L'\\';
}

ErrorOr<NonnullRefPtr<ReadablePaths>> ReadablePaths::create(Policy const& policy)
{
    auto readable_paths = TRY(adopt_nonnull_ref_or_enomem(new (nothrow) ReadablePaths));
    for (auto const& path : policy.paths) {
        // NB: A policy is made before it is known where everything is, and a path that was left empty allows nothing.
        if (path.path.is_empty())
            continue;

        // NB: A path that the system does not take for one of a file, such as the name of a device, allows nothing.
        auto as_written = absolute_path(path.path);
        if (as_written.is_error())
            continue;

        AllowedPath allowed_path;
        allowed_path.as_written = as_written.release_value();

        // NB: What is not there yet is not opened for the helper either, as it could not be told from what a link
        //     leads to.
        if (auto handle = open_literally(allowed_path.as_written, FILE_READ_ATTRIBUTES); !handle.is_error()) {
            ScopeGuard close_handle = [&] { CloseHandle(handle.value()); };
            allowed_path.as_opened = TRY(final_path_of(handle.value()));
        }

        remove_trailing_separators(allowed_path.as_written);
        TRY(readable_paths->m_allowed_paths.try_append(move(allowed_path)));
    }
    return readable_paths;
}

ErrorOr<Core::Handle> ReadablePaths::open(StringView path, Core::AccessBroker::File file) const
{
    auto requested_path = TRY(absolute_path(path));

    // The path is first held against the policy as it is written, so that nothing is opened, or found not to be there,
    // for a helper that asks for what it may not have. Opening a path can do something: on another machine, it logs
    // the user in there.
    auto is_allowed_as_written = any_of(m_allowed_paths, [&](auto const& allowed_path) {
        return is_at_or_under(requested_path, allowed_path.as_written);
    });
    if (!is_allowed_as_written)
        return Error::from_errno(EACCES);

    // A handle allows what it was opened for, whoever holds it, so this one is opened for no more than what was asked.
    DWORD access = file == Core::AccessBroker::File::Contents ? GENERIC_READ : FILE_READ_ATTRIBUTES;
    auto* handle = TRY(open_literally(requested_path, access));
    ArmedScopeGuard close_handle = [&] { CloseHandle(handle); };

    // Then what was opened is held against the policy, as a link under an allowed directory may lead out of it.
    if (GetFileType(handle) != FILE_TYPE_DISK)
        return Error::from_errno(EACCES);
    auto opened_path = TRY(final_path_of(handle));
    auto is_allowed_as_opened = any_of(m_allowed_paths, [&](auto const& allowed_path) {
        return is_at_or_under(opened_path, allowed_path.as_opened);
    });
    if (!is_allowed_as_opened)
        return Error::from_errno(EACCES);

    close_handle.disarm();
    return Core::Handle::adopt(handle);
}

ErrorOr<NonnullRefPtr<Core::ProcessFileAccess const>> readable_paths_of(Policy const& policy)
{
    return TRY(ReadablePaths::create(policy));
}

}
