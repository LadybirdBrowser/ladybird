/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/ByteBuffer.h>
#include <AK/LexicalPath.h>
#include <AK/ScopeGuard.h>
#include <AK/Time.h>
#include <LibCore/File.h>
#include <LibCore/Process.h>
#include <LibCore/System.h>
#include <LibWebView/SystemDescription.h>
#include <LibWebView/UpdateCheck.h>
#include <UI/Qt/UpdateInstaller.h>

#include <errno.h>
#include <fcntl.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

namespace Ladybird {

// The AppImage is noted before main() runs, while it still is the file that this process runs from.
static struct stat const s_appimage_at_start = [] {
    struct stat file {};
    if (auto const* path = getenv("APPIMAGE"))
        (void)stat(path, &file);
    return file;
}();

static ErrorOr<void> copy_to(int fd, ByteString const& source_path, struct stat const& replaced_file)
{
    auto copy = TRY(Core::File::adopt_fd(fd, Core::File::OpenMode::Write));
    auto source = TRY(Core::File::open(source_path, Core::File::OpenMode::Read));
    auto buffer = TRY(ByteBuffer::create_uninitialized(1 * MiB));
    while (!source->is_eof())
        TRY(copy->write_until_depleted(TRY(source->read_some(buffer))));

    // The copy keeps the group of the file that it replaces if this user can give it that group.
    (void)Core::System::fchown(fd, -1, replaced_file.st_gid);
    TRY(Core::System::fchmod(fd, (replaced_file.st_mode & 0777) | S_IXUSR));
    if (fsync(fd) < 0)
        return Error::from_syscall("fsync"sv, errno);
    return {};
}

// A new version can need something that this system does not have, such as a newer C library.
static ErrorOr<void> check_that_it_starts(ByteString const& path)
{
    static constexpr auto longest_wait = AK::Duration::from_seconds(60);

    Array<ByteString, 1> arguments { "--version" };
    auto process = TRY(Core::Process::spawn({
        .executable = path,
        .arguments = arguments,
        .standard_output = Core::StandardStream::null_device(),
    }));
    auto deadline = MonotonicTime::now() + longest_wait;
    for (;;) {
        auto result = TRY(Core::System::waitpid(process.pid(), WNOHANG));
        if (result.pid == process.pid()) {
            if (WIFEXITED(result.status) && WEXITSTATUS(result.status) == 0)
                return {};
            return Error::from_string_literal("The new AppImage does not start on this system");
        }
        if (MonotonicTime::now() >= deadline) {
            (void)process.terminate(Core::Process::TerminationMode::Forceful);
            (void)process.wait_for_termination();
            return Error::from_string_literal("The new AppImage takes too long to start");
        }
        usleep(10'000);
    }
}

ErrorOr<RunningUpdateInstaller> RunningUpdateInstaller::start(ByteString const& path, StringView version)
{
    auto appimage = WebView::path_of_replaceable_appimage();
    if (!appimage.has_value())
        return Error::from_string_literal("The AppImage of this copy cannot be replaced");
    auto replaced_file = TRY(Core::System::stat(*appimage));

    RunningUpdateInstaller installer {
        .waits_for_browser_to_end = [] { return true; },
        .has_ended = [] { return false; },
        .executable_to_start = *appimage,
    };

    // Another file took the place of the AppImage, for example an update that another profile installed. That file
    // stays, and the restart starts it.
    if (s_appimage_at_start.st_dev != replaced_file.st_dev || s_appimage_at_start.st_ino != replaced_file.st_ino)
        return installer;

    // The new AppImage takes the place of the old one in a single step if both are in the same directory. This process
    // keeps running from the old one.
    auto directory = LexicalPath::dirname(*appimage);
    auto copy_path = ByteString::formatted("{}/.ladybird-update-XXXXXX", directory);
    auto pattern = TRY(ByteBuffer::copy(copy_path.characters(), copy_path.length() + 1));
    auto fd = TRY(Core::System::mkstemp({ reinterpret_cast<char*>(pattern.data()), pattern.size() }));
    copy_path = ByteString { reinterpret_cast<char const*>(pattern.data()) };
    ArmedScopeGuard remove_copy = [&] { (void)Core::System::unlink(copy_path); };

    TRY(copy_to(fd, path, replaced_file));
    TRY(WebView::check_appimage(copy_path, WebView::attestation_path(path), version));
    TRY(check_that_it_starts(copy_path));
    TRY(Core::System::rename(copy_path, *appimage));
    remove_copy.disarm();

    if (auto directory_fd = Core::System::open(directory, O_RDONLY | O_DIRECTORY | O_CLOEXEC); !directory_fd.is_error()) {
        (void)fsync(directory_fd.value());
        (void)Core::System::close(directory_fd.value());
    }

    return installer;
}

}
