/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/LexicalPath.h>
#include <AK/Random.h>
#include <AK/ScopeGuard.h>
#include <AK/Utf16String.h>
#include <LibCore/Directory.h>
#include <LibCore/File.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibFileSystem/FileSystem.h>
#include <LibURL/URL.h>
#include <LibWebCommon/HTML/SelectedFile.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/Utilities.h>

#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#endif

#if defined(AK_OS_LINUX)
#    include <linux/magic.h>
#    include <unistd.h>
#endif

namespace WebView {

#if defined(AK_OS_LINUX)
Core::Handle open_helper_executable(StringView path)
{
    auto fd = Core::System::open(path, O_RDONLY | O_CLOEXEC | O_NONBLOCK);
    if (fd.is_error())
        return {};
    auto handle = Core::Handle::adopt(fd.value());
    if (!FileSystem::is_regular_file(handle.fd()))
        return {};
    if (Core::System::access(ByteString::formatted("/proc/self/fd/{}", handle.fd()), X_OK).is_error())
        return {};
    // A script's interpreter can't reopen /dev/fd/N after execveat() closes the descriptor.
    char header[2];
    if (pread(handle.fd(), header, sizeof(header), 0) != sizeof(header) || StringView(header, sizeof(header)) == "#!"sv)
        return {};
    if (handle.fd() <= STDERR_FILENO) {
        auto duplicate = Core::System::fcntl(handle.fd(), F_DUPFD_CLOEXEC, STDERR_FILENO + 1);
        if (duplicate.is_error())
            return {};
        return Core::Handle::adopt(duplicate.value());
    }
    return handle;
}
#endif

ErrorOr<Web::HTML::SelectedFile> create_selected_file(ByteString const& file_path)
{
    // FIXME: Implement the File and Directory Entries API.
    //        https://wicg.github.io/entries-api/
    if (FileSystem::is_directory(file_path))
        return Error::from_string_literal("Only files may currently be selected");

    // https://html.spec.whatwg.org/multipage/input.html#file-upload-state-(type=file):concept-input-file-path
    // Filenames must not contain path components, even in the case that a user has selected an entire directory
    // hierarchy or multiple files with the same name from different directories.
    auto name = Utf16String::from_utf8(LexicalPath::basename(file_path));

    auto file = TRY(Core::File::open(file_path, Core::File::OpenMode::Read));
    auto last_modified = Web::HTML::SelectedFile::last_modified_time_of_file(file->handle());
    return Web::HTML::SelectedFile { move(name), IPC::File::adopt_file(move(file)), last_modified };
}

ErrorOr<IPC::File> open_local_file_for_renderer(ByteString const& path)
{
#if defined(AK_OS_WINDOWS)
    auto file = TRY(Core::File::open(path, Core::File::OpenMode::Read));

    // Files and directories are disk handles, while devices and pipes are not.
    if (GetFileType(file->handle().native()) != FILE_TYPE_DISK)
        return Error::from_errno(EACCES);
    return IPC::File::adopt_file(move(file));
#else
    auto canonical_path = TRY(FileSystem::real_path(path));

#    if defined(AK_OS_MACOS)
    // A /dev/fd entry opens a descriptor of the UI process, which reads as whatever file is behind it. Only the path
    // says it's on devfs, so this is checked before the open.
    auto path_file_system = TRY(Core::System::statfs(canonical_path));
    if (StringView { path_file_system.f_fstypename, strnlen(path_file_system.f_fstypename, sizeof(path_file_system.f_fstypename)) } == "devfs"sv)
        return Error::from_errno(EACCES);
#    endif

    auto file = TRY(Core::File::open_regular_file_or_directory(canonical_path));

#    if defined(AK_OS_LINUX)
    // procfs and sysfs can be mounted anywhere and expose information about the opening process.
    auto file_system = TRY(Core::System::fstatfs(file->fd()));
    if (file_system.f_type == PROC_SUPER_MAGIC || file_system.f_type == SYSFS_MAGIC)
        return Error::from_errno(EACCES);
#    endif

    return IPC::File::adopt_file(move(file));
#endif
}

ErrorOr<ByteString> existing_downloads_directory()
{
    auto downloads_directory = Core::StandardPaths::downloads_directory();
    // NB: A relative path would name another directory depending on where the browser was started.
    if (!LexicalPath { downloads_directory }.is_absolute())
        return Error::from_errno(EINVAL);
    if (!FileSystem::exists(downloads_directory))
        return Error::from_errno(ENOENT);
    if (!FileSystem::is_directory(downloads_directory))
        return Error::from_errno(ENOTDIR);
    return downloads_directory;
}

ErrorOr<ByteString> ensure_downloads_directory()
{
    auto create_if_missing = []() -> ErrorOr<ByteString> {
        auto existing_directory = existing_downloads_directory();
        if (!existing_directory.is_error() || existing_directory.error().code() != ENOENT)
            return existing_directory;

        // NB: This fails if the directory that it is in is missing. Something else may have created it by now.
        if (auto result = Core::System::mkdir(Core::StandardPaths::downloads_directory(), 0755); result.is_error() && result.error().code() != EEXIST)
            return result.release_error();
        return existing_downloads_directory();
    };

    auto downloads_directory = create_if_missing();
    if (downloads_directory.is_error())
        dbgln("Unable to use the downloads directory {}: {}. Use the XDG_DOWNLOAD_DIR environment variable to set a new downloads directory", Core::StandardPaths::downloads_directory(), downloads_directory.error());
    return downloads_directory;
}

ErrorOr<JsonObject> read_json_file(ByteString const& path)
{
    auto file = Core::File::open(path, Core::File::OpenMode::Read);
    if (file.is_error()) {
        if (file.error().is_errno() && file.error().code() == ENOENT)
            return JsonObject {};
        return file.release_error();
    }

    auto contents = TRY(file.value()->read_until_eof());
    auto json = TRY(JsonValue::from_string(contents));

    if (!json.is_object())
        return Error::from_string_literal("Expected parsed JSON value to be an object");
    return move(json.as_object());
}

static ErrorOr<ByteString> json_file_destination(ByteString path)
{
    while (FileSystem::is_link(path)) {
        auto resolved = FileSystem::real_path(path);
#if !defined(AK_OS_WINDOWS)
        if (resolved.is_error() && resolved.error().is_errno() && resolved.error().code() == ENOENT) {
            auto target = TRY(Core::System::readlink(path));
            auto slash = path.find_last('/');
            if (slash.has_value() && !LexicalPath::is_absolute_path(target))
                target = ByteString::formatted("{}{}", path.substring_view(0, *slash + 1), target);
            path = move(target);
            continue;
        }
#endif
        return resolved;
    }
    return path;
}

ErrorOr<void> write_json_file(ByteString const& path, JsonValue const& value)
{
    using OpenMode = Core::File::OpenMode;

    auto directory = LexicalPath { path }.parent();
    TRY(Core::Directory::create(directory, Core::Directory::CreateDirectories::Yes));

    auto destination = TRY(json_file_destination(path));
    auto metadata = Core::File::stat(destination);
    if (!metadata.is_error()) {
        if (!S_ISREG(metadata.value().st_mode))
            return Error::from_errno(EINVAL);
        // On Windows, stat() also succeeds for a symbolic link whose target is missing.
        auto writable = Core::File::open(destination, OpenMode::Write | OpenMode::Append | OpenMode::DontCreate);
        if (writable.is_error() && (!writable.error().is_errno() || writable.error().code() != ENOENT))
            return writable.release_error();
    } else if (!metadata.error().is_errno() || metadata.error().code() != ENOENT) {
        return metadata.release_error();
    }

#if defined(AK_OS_WINDOWS)
    auto slash = destination.find_any_of("/\\"sv, ByteString::SearchDirection::Backward);
#else
    auto slash = destination.find_last('/');
#endif
    auto prefix = destination.substring_view(0, slash.has_value() ? *slash + 1 : 0);
    auto temporary_path = ByteString::formatted("{}.{:016x}.tmp", prefix, get_random<u64>());
    auto creation_mode = metadata.is_error() ? 0644 : 0600;
    auto temporary_file = TRY(Core::File::open(temporary_path, OpenMode::Write | OpenMode::MustBeNew, creation_mode));
    ArmedScopeGuard cleanup = [&] {
        (void)FileSystem::remove(temporary_path, FileSystem::RecursionMode::Disallowed);
    };
    {
        auto file = move(temporary_file);
        TRY(file->write_until_depleted(value.serialized()));
#if !defined(AK_OS_WINDOWS)
        if (!metadata.is_error()) {
            auto group = metadata.value().st_gid;
            mode_t permissions = metadata.value().st_mode & 0777;
            if (TRY(file->stat()).st_gid != group && Core::System::fchown(file->fd(), -1, group).is_error())
                permissions &= ~0077;
            TRY(Core::System::fchmod(file->fd(), permissions));
        }
#endif
    }
    TRY(FileSystem::move_file(destination, temporary_path));
    cleanup.disarm();
    return {};
}

ByteString sleep_inhibition_reason(StringView activity, URL::URL const& url, IsPrivate is_private)
{
    if (is_private == IsPrivate::Yes || !url.host().has_value())
        return activity;
    auto host = url.serialized_host();
    if (host.is_empty())
        return activity;
    return ByteString::formatted("{} on {}", activity, host);
}

void warn_of_store_write_failure(StringView database_name, Atomic<bool>& has_warned, ErrorOr<void> const& result)
{
    if (!result.is_error() || has_warned.exchange(true))
        return;
    warnln("Unable to write to the {} database, which may be read-only or full: {}", database_name, result.error());
}

void warn_of_store_delete_failure(StringView database_name, ErrorOr<void> const& result)
{
    if (result.is_error())
        warnln("Unable to remove entries from the {} database, which may be read-only or full: {}", database_name, result.error());
}

}
