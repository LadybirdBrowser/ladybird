/*
 * Copyright (c) 2021, sin-ack <sin-ack@protonmail.com>
 * Copyright (c) 2022, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/BufferedStream.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Stream.h>
#include <AK/Time.h>
#include <LibCore/Export.h>
#include <LibCore/Handle.h>
#include <sys/stat.h>

#ifdef AK_OS_WINDOWS
// The CRT's <sys/stat.h> lacks the POSIX file-type classification macros.
#    ifndef S_ISDIR
#        define S_ISDIR(mode) (((mode) & S_IFMT) == S_IFDIR)
#    endif
#    ifndef S_ISREG
#        define S_ISREG(mode) (((mode) & S_IFMT) == S_IFREG)
#    endif
#endif

namespace Core {

class CORE_API File final : public SeekableStream {
    AK_MAKE_NONCOPYABLE(File);

public:
    enum class OpenMode : unsigned {
        NotOpen = 0,
        Read = 1,
        Write = 2,
        ReadWrite = 3,
        Append = 4,
        Truncate = 8,
        MustBeNew = 16,
        KeepOnExec = 32,
        Nonblocking = 64,
        DontCreate = 128,
        NoFollow = 256,
    };

    enum class ShouldCloseFileDescriptor {
        Yes,
        No,
    };

    static ErrorOr<NonnullOwnPtr<File>> open(StringView filename, OpenMode, mode_t = 0644);
    static ErrorOr<NonnullOwnPtr<File>> adopt_handle(Handle, OpenMode, ShouldCloseFileDescriptor = ShouldCloseFileDescriptor::Yes);

#if !defined(AK_OS_WINDOWS)
    static ErrorOr<NonnullOwnPtr<File>> adopt_fd(int fd, OpenMode, ShouldCloseFileDescriptor = ShouldCloseFileDescriptor::Yes);
    static ErrorOr<NonnullOwnPtr<File>> open_regular_file_or_directory(StringView canonical_path);
#endif

    static ErrorOr<NonnullOwnPtr<File>> standard_input();
    static ErrorOr<NonnullOwnPtr<File>> standard_output();
    static ErrorOr<NonnullOwnPtr<File>> standard_error();
    File(File&& other) { operator=(move(other)); }

    File& operator=(File&& other)
    {
        if (&other == this)
            return *this;

        m_mode = exchange(other.m_mode, OpenMode::NotOpen);
        (void)m_handle.release();
        m_handle = move(other.m_handle);
        m_last_read_was_eof = exchange(other.m_last_read_was_eof, false);
        return *this;
    }

    virtual ErrorOr<Bytes> read_some(Bytes) override;
    // Reads at the offset rather than at the position of the file.
    ErrorOr<Bytes> read_some_at(Bytes, u64 offset);
    ErrorOr<void> read_until_filled_at(Bytes, u64 offset);
    virtual ErrorOr<ByteBuffer> read_until_eof(size_t block_size = 4096) override;
    virtual ErrorOr<size_t> write_some(ReadonlyBytes) override;
    virtual bool is_eof() const override;
    virtual bool is_open() const override;
    virtual void close() override;
    virtual ErrorOr<size_t> seek(i64 offset, SeekMode) override;
    virtual ErrorOr<size_t> tell() const override;
    virtual ErrorOr<void> truncate(size_t length) override;

    ErrorOr<struct stat> stat() const;

    ErrorOr<bool> try_lock_until_closed();

    static ErrorOr<struct stat> stat(StringView path);
    static ErrorOr<struct stat> fstat(Handle const&);

    struct SizeAndModificationTime {
        u64 size { 0 };
        UnixDateTime modification_time;

        bool operator==(SizeAndModificationTime const&) const = default;
    };
    // The size and modification time of the file, in full, which struct stat cannot hold on Windows.
    static ErrorOr<SizeAndModificationTime> size_and_modification_time(Handle const&);

#if !defined(AK_OS_WINDOWS)
    static ErrorOr<struct stat> fstat(int fd);

    // Sets the blocking mode of the file. If blocking mode is disabled, reads
    // will fail with EAGAIN when there's no data available to read, and writes
    // will fail with EAGAIN when the data cannot be written without blocking
    // (due to the send buffer being full, for example).
    // See also Socket::set_blocking.
    ErrorOr<void> set_blocking(bool enabled);
#endif

    Handle const& handle() const { return m_handle; }
    [[nodiscard]] Handle leak_handle() { return move(m_handle); }

#if !defined(AK_OS_WINDOWS)
    int leak_fd()
    {
        m_should_close_file_descriptor = ShouldCloseFileDescriptor::No;
        return fd();
    }

    int fd() const;
#endif

    virtual ~File() override
    {
        if (m_should_close_file_descriptor == ShouldCloseFileDescriptor::Yes)
            close();
        else
            (void)m_handle.release();
    }

#if !defined(AK_OS_WINDOWS)
    // Translates an OpenMode into O_* flags; only meaningful for the POSIX backend.
    static int open_mode_to_options(OpenMode mode);
#endif

private:
    File(OpenMode mode, ShouldCloseFileDescriptor should_close = ShouldCloseFileDescriptor::Yes)
        : m_mode(mode)
        , m_should_close_file_descriptor(should_close)
    {
    }

    ErrorOr<void> open_path(StringView filename, mode_t);

    OpenMode m_mode { OpenMode::NotOpen };
    Handle m_handle;
#if defined(AK_OS_WINDOWS)
    Handle m_overlapped_read_event;
#endif
    bool m_last_read_was_eof { false };
    ShouldCloseFileDescriptor m_should_close_file_descriptor { ShouldCloseFileDescriptor::Yes };

    size_t m_file_offset { 0 };
};

AK_ENUM_BITWISE_OPERATORS(File::OpenMode)

using InputBufferedFile = InputBufferedSeekable<File>;
using OutputBufferedFile = OutputBufferedSeekable<File>;

}
