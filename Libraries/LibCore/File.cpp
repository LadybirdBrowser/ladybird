/*
 * Copyright (c) 2018-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, sin-ack <sin-ack@protonmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/LexicalPath.h>
#include <AK/Random.h>
#include <LibCore/File.h>
#include <LibCore/System.h>

#if !defined(AK_OS_WINDOWS)
#    include <unistd.h>
#else
#    include <AK/Windows.h>
#    include <io.h>
#    include <stdio.h>
#endif

namespace Core {

ErrorOr<NonnullOwnPtr<File>> File::open(StringView filename, OpenMode mode, mode_t permissions)
{
    if (filename.contains('\0'))
        return Error::from_errno(EINVAL);

    auto file = TRY(adopt_nonnull_own_or_enomem(new (nothrow) File(mode)));
    TRY(file->open_path(filename, permissions));
    return file;
}

ErrorOr<NonnullOwnPtr<File>> File::adopt_handle(Handle handle, OpenMode mode, ShouldCloseFileDescriptor should_close_file_descriptor)
{
    if (!handle.is_valid()) {
        return Error::from_errno(EBADF);
    }

    if (!has_any_flag(mode, OpenMode::ReadWrite)) {
        dbgln("Core::File::adopt_handle: Attempting to adopt a file with neither Read nor Write specified in mode");
        return Error::from_errno(EINVAL);
    }

    auto file = TRY(adopt_nonnull_own_or_enomem(new (nothrow) File(mode, should_close_file_descriptor)));
    file->m_handle = move(handle);
    return file;
}

ErrorOr<File::TemporaryFile> File::create_temporary(StringView directory, StringView prefix, StringView suffix, OpenMode mode)
{
    static constexpr int max_attempts = 100;

    for (int attempt = 0; attempt < max_attempts; ++attempt) {
        auto name = ByteString::formatted("{}{:016x}{}", prefix, get_random<u64>(), suffix);
        VERIFY(LexicalPath::basename(name) == name);
        auto path = LexicalPath::join(directory, name).string();
        auto file = open(path, mode | OpenMode::MustBeNew, 0600);
        if (!file.is_error())
            return TemporaryFile { file.release_value(), move(path) };
        if (file.error().code() != EEXIST)
            return file.release_error();
    }
    return Error::from_errno(EEXIST);
}

#if !defined(AK_OS_WINDOWS)
ErrorOr<NonnullOwnPtr<File>> File::adopt_fd(int fd, OpenMode mode, ShouldCloseFileDescriptor should_close_file_descriptor)
{
    if (fd < 0) {
        return Error::from_errno(EBADF);
    }

    if (!has_any_flag(mode, OpenMode::ReadWrite)) {
        dbgln("Core::File::adopt_fd: Attempting to adopt a file with neither Read nor Write specified in mode");
        return Error::from_errno(EINVAL);
    }

    auto file = TRY(adopt_nonnull_own_or_enomem(new (nothrow) File(mode, should_close_file_descriptor)));
    file->m_handle = Handle::adopt(fd);
    return file;
}

int File::fd() const
{
    return m_handle.fd();
}
#endif

#if defined(AK_OS_WINDOWS)
static ErrorOr<NonnullOwnPtr<File>> adopt_standard_stream(FILE* stream, File::OpenMode mode)
{
    auto handle = _get_osfhandle(_fileno(stream));
    if (handle < 0)
        return Error::from_errno(EBADF);
    return File::adopt_handle(Handle::adopt(reinterpret_cast<HANDLE>(handle)), mode, File::ShouldCloseFileDescriptor::No);
}
#endif

ErrorOr<NonnullOwnPtr<File>> File::standard_input()
{
#if defined(AK_OS_WINDOWS)
    return adopt_standard_stream(stdin, OpenMode::Read);
#else
    return File::adopt_fd(STDIN_FILENO, OpenMode::Read, ShouldCloseFileDescriptor::No);
#endif
}
ErrorOr<NonnullOwnPtr<File>> File::standard_output()
{
#if defined(AK_OS_WINDOWS)
    return adopt_standard_stream(stdout, OpenMode::Write);
#else
    return File::adopt_fd(STDOUT_FILENO, OpenMode::Write, ShouldCloseFileDescriptor::No);
#endif
}
ErrorOr<NonnullOwnPtr<File>> File::standard_error()
{
#if defined(AK_OS_WINDOWS)
    return adopt_standard_stream(stderr, OpenMode::Write);
#else
    return File::adopt_fd(STDERR_FILENO, OpenMode::Write, ShouldCloseFileDescriptor::No);
#endif
}
ErrorOr<ByteBuffer> File::read_until_eof(size_t block_size)
{
    // Note: This is used as a heuristic, it's not valid for devices or virtual files.
    auto const potential_file_size = TRY(stat()).st_size;

    return read_until_eof_impl(block_size, potential_file_size);
}

bool File::is_eof() const { return m_last_read_was_eof; }
bool File::is_open() const { return m_handle.is_valid(); }

void File::close()
{
    if (!is_open()) {
        return;
    }

#if defined(AK_OS_WINDOWS)
    m_handle.close();
#else
    // NOTE: The closing of the file can be interrupted by a signal, in which
    // case EINTR will be returned by the close syscall. So let's try closing
    // the file until we aren't interrupted by rude signals. :^)
    auto fd = m_handle.release();
    ErrorOr<void> result;
    do {
        result = System::close(fd);
    } while (result.is_error() && result.error().code() == EINTR);

    VERIFY(!result.is_error());
#endif
}

ErrorOr<size_t> File::tell() const
{
    return m_file_offset;
}

}
