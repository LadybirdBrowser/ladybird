/*
 * Copyright (c) 2026, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <AK/NumericLimits.h>
#include <AK/Platform.h>
#include <AK/Vector.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/MappedFile.h>
#include <LibCore/System.h>
#include <LibTest/TestCase.h>
#include <string.h>

#ifdef AK_OS_WINDOWS
#    include <AK/Windows.h>
#else
#    include <errno.h>
#    include <fcntl.h>
#    include <sys/mman.h>
#    include <unistd.h>
#endif

TEST_CASE(create_with_size)
{
    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(1024));
    EXPECT(buffer.is_valid());
    EXPECT(buffer.handle().is_valid());
    EXPECT_EQ(buffer.size(), 1024u);
    EXPECT_NE(buffer.data<void>(), nullptr);
    EXPECT_EQ(buffer.bytes().size(), 1024u);
}

TEST_CASE(create_with_size_produces_independent_buffers)
{
    Vector<Core::AnonymousBuffer> buffers;
    for (u8 i = 0; i < 64; ++i) {
        auto buffer = MUST(Core::AnonymousBuffer::create_with_size(64));
        EXPECT(buffer.is_valid());
        *buffer.data<u8>() = i;
        buffers.append(move(buffer));
    }

    for (u8 i = 0; i < 64; ++i)
        EXPECT_EQ(*buffers[i].data<u8>(), i);
}

TEST_CASE(default_constructed_is_invalid)
{
    Core::AnonymousBuffer buffer;
    EXPECT(!buffer.is_valid());
    EXPECT_EQ(buffer.size(), 0u);
    EXPECT_EQ(buffer.data<void>(), nullptr);
    EXPECT(buffer.bytes().is_empty());
}

TEST_CASE(read_and_write_contents)
{
    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(64));

    auto const payload = "hello, anonymous buffer!"sv;
    memcpy(buffer.data<void>(), payload.characters_without_null_termination(), payload.length());

    auto const* data = buffer.data<char const>();
    StringView read_back { data, payload.length() };
    EXPECT_EQ(read_back, payload);
}

TEST_CASE(create_with_zero_size)
{
    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(0));
    EXPECT(buffer.is_valid());
    EXPECT_EQ(buffer.size(), 0u);
    EXPECT(buffer.bytes().is_empty());

    auto mirror = MUST(Core::AnonymousBuffer::create_from_handle(MUST(buffer.handle().duplicate()), 0));
    EXPECT(mirror.is_valid());
    EXPECT_EQ(mirror.size(), 0u);
    EXPECT(mirror.bytes().is_empty());
}

#if !defined(AK_OS_WINDOWS)
TEST_CASE(reconstruct_from_anon_fd_shares_memory)
{
    auto original = MUST(Core::AnonymousBuffer::create_with_size(128));

    auto const payload = "shared across mappings"sv;
    memcpy(original.data<void>(), payload.characters_without_null_termination(), payload.length());

    auto fd = MUST(Core::System::dup(original.fd()));
    auto mirror = MUST(Core::AnonymousBuffer::create_from_anon_fd(fd, original.size()));

    EXPECT(mirror.is_valid());
    EXPECT_EQ(mirror.size(), original.size());

    StringView mirrored { mirror.data<char const>(), payload.length() };
    EXPECT_EQ(mirrored, payload);
}
#endif

TEST_CASE(reconstruct_from_handle_shares_memory)
{
    auto original = MUST(Core::AnonymousBuffer::create_with_size(128));
    auto mirror = MUST(Core::AnonymousBuffer::create_from_handle(MUST(original.handle().duplicate()), original.size()));
    EXPECT(mirror.is_valid());
    EXPECT_EQ(mirror.size(), original.size());

    auto const payload = "written after the copy was made"sv;
    memcpy(original.data<void>(), payload.characters_without_null_termination(), payload.length());
    EXPECT_EQ((StringView { mirror.data<char const>(), payload.length() }), payload);
}

TEST_CASE(map_from_anon_fd_as_read_only)
{
    auto original = MUST(Core::AnonymousBuffer::create_with_size(128));

    auto const payload = "mapped read-only"sv;
    memcpy(original.data<void>(), payload.characters_without_null_termination(), payload.length());

    auto mapping = MUST(Core::MappedFile::map_from_shared_memory(MUST(original.handle().duplicate()), "anonymous buffer"sv, original.size()));

    EXPECT_EQ(mapping->bytes().slice(0, payload.length()), payload.bytes());
}

TEST_CASE(snapshot_has_independent_contents)
{
    auto original = MUST(Core::AnonymousBuffer::create_with_size(128));

    auto const payload = "copied into private memory"sv;
    memcpy(original.data<void>(), payload.characters_without_null_termination(), payload.length());

    auto snapshot = MUST(original.snapshot());
    EXPECT_EQ(snapshot.size(), original.size());
    EXPECT_EQ(StringView(snapshot.data<char const>(), payload.length()), payload);

    original.data<char>()[0] = 'C';
    EXPECT_EQ(StringView(snapshot.data<char const>(), payload.length()), payload);
}

TEST_CASE(snapshot_copies_only_the_requested_range)
{
    auto original = MUST(Core::AnonymousBuffer::create_with_size(16));
    for (u8 i = 0; i < 16; ++i)
        original.data<u8>()[i] = i;
    auto snapshot = MUST(original.snapshot(4, 8));
    EXPECT_EQ(snapshot.size(), 8u);
    for (u8 i = 0; i < 8; ++i)
        EXPECT_EQ(snapshot.data<u8>()[i], i + 4);
    original.data<u8>()[4] = 0;
    EXPECT_EQ(snapshot.data<u8>()[0], 4);
    EXPECT(original.snapshot(17, 0).is_error());
    EXPECT(original.snapshot(4, 13).is_error());
    EXPECT(original.snapshot(4, NumericLimits<size_t>::max()).is_error());
    EXPECT_EQ(MUST(original.snapshot(16, 0)).size(), 0u);
}

TEST_CASE(snapshot_rejects_an_invalid_buffer)
{
    EXPECT(Core::AnonymousBuffer {}.snapshot().is_error());
}

TEST_CASE(validate_backing_size_accepts_a_fully_backed_buffer)
{
    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(2 * static_cast<size_t>(PAGE_SIZE)));
    EXPECT(!buffer.validate_backing_size().is_error());

    auto mirror = MUST(Core::AnonymousBuffer::create_from_handle(MUST(buffer.handle().duplicate()), buffer.size()));
    EXPECT(!mirror.validate_backing_size().is_error());
}

TEST_CASE(validate_backing_size_rejects_an_invalid_buffer)
{
    EXPECT(Core::AnonymousBuffer {}.validate_backing_size().is_error());
}

#if (defined(AK_OS_LINUX) || defined(AK_OS_FREEBSD)) && defined(F_ADD_SEALS) && defined(F_GET_SEALS) && defined(F_SEAL_GROW) && defined(F_SEAL_SHRINK)
TEST_CASE(create_sealable_buffer)
{
    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(128));
    MUST(Core::System::fcntl(buffer.fd(), F_ADD_SEALS, F_SEAL_GROW | F_SEAL_SHRINK));
    auto seals = MUST(Core::System::fcntl(buffer.fd(), F_GET_SEALS, static_cast<uintptr_t>(0)));
    EXPECT_EQ(seals & (F_SEAL_GROW | F_SEAL_SHRINK), F_SEAL_GROW | F_SEAL_SHRINK);
}

TEST_CASE(snapshot_rejects_a_buffer_larger_than_its_backing_store)
{
    auto original = MUST(Core::AnonymousBuffer::create_with_size(64));
    auto fd = MUST(Core::System::dup(original.fd()));
    auto oversized = MUST(Core::AnonymousBuffer::create_from_anon_fd(fd, 128));
    EXPECT(oversized.snapshot().is_error());
}
#endif

#ifdef AK_OS_MACOS
TEST_CASE(validate_backing_size_rejects_a_regular_file)
{
    char path[] = "/tmp/anonymous-buffer-regular-file-XXXXXX";
    auto fd = mkstemp(path);
    VERIFY(fd >= 0);
    VERIFY(unlink(path) == 0);
    VERIFY(ftruncate(fd, 4096) == 0);
    auto buffer = MUST(Core::AnonymousBuffer::create_from_anon_fd(fd, 4096));
    EXPECT(buffer.validate_backing_size().is_error());
}
#endif

#ifndef AK_OS_WINDOWS
TEST_CASE(failed_creation_from_an_fd_closes_the_fd)
{
    auto pipe_fds_ends = MUST(Core::System::pipe2(0));
    Array<int, 2> pipe_fds { pipe_fds_ends[0].release(), pipe_fds_ends[1].release() };
    MUST(Core::System::close(pipe_fds[1]));

    // Pipes cannot be mapped, so creation fails and must close the fd it took ownership of.
    auto result = Core::AnonymousBuffer::create_from_anon_fd(pipe_fds[0], 0x1000);
    EXPECT(result.is_error());
    EXPECT_EQ(fcntl(pipe_fds[0], F_GETFD), -1);
    EXPECT_EQ(errno, EBADF);
}
#else
TEST_CASE(failed_creation_from_a_handle_closes_the_handle)
{
    HANDLE event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    EXPECT(event != nullptr);

    // An event handle cannot back a file mapping, so creation fails and must close the handle it took ownership of.
    auto result = Core::AnonymousBuffer::create_from_handle(Core::Handle::adopt(event), 0x1000);
    EXPECT(result.is_error());

    DWORD handle_flags = 0;
    EXPECT_EQ(GetHandleInformation(event, &handle_flags), 0);
    EXPECT_EQ(GetLastError(), static_cast<DWORD>(ERROR_INVALID_HANDLE));
}
#endif

#ifdef AK_OS_LINUX
TEST_CASE(create_with_size_seals_immutable_size)
{
    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(8192));
    EXPECT(buffer.is_valid());

    int seals = fcntl(buffer.fd(), F_GET_SEALS);
    EXPECT(seals >= 0);
    EXPECT((seals & F_SEAL_SHRINK) != 0);
    EXPECT((seals & F_SEAL_GROW) != 0);

    // Shrinking a sealed fd is refused with EPERM — the SIGBUS DoS this guards against.
    errno = 0;
    EXPECT(ftruncate(buffer.fd(), 4096) < 0);
    EXPECT_EQ(errno, EPERM);

    // The memory stays writable (deliberately no F_SEAL_WRITE).
    auto* data = buffer.data<u8>();
    data[0] = 0x5a;
    EXPECT_EQ(data[0], static_cast<u8>(0x5a));
}

static int create_unsealed_memfd(size_t size, unsigned flags)
{
    auto fd = memfd_create("", MFD_CLOEXEC | flags);
    VERIFY(fd >= 0);
    VERIFY(ftruncate(fd, static_cast<off_t>(size)) == 0);
    return fd;
}

TEST_CASE(validate_backing_size_seals_a_received_buffer)
{
    auto const page_size = static_cast<size_t>(PAGE_SIZE);
    auto buffer = MUST(Core::AnonymousBuffer::create_from_anon_fd(create_unsealed_memfd(2 * page_size, MFD_ALLOW_SEALING), 2 * page_size));
    EXPECT(!buffer.validate_backing_size().is_error());

    // The sender still holds the fd, but can no longer pull the pages out from under the mapping.
    errno = 0;
    EXPECT(ftruncate(buffer.fd(), static_cast<off_t>(page_size)) < 0);
    EXPECT_EQ(errno, EPERM);
}

TEST_CASE(validate_backing_size_rejects_a_buffer_that_cannot_be_sealed)
{
    auto buffer = MUST(Core::AnonymousBuffer::create_from_anon_fd(create_unsealed_memfd(4096, 0), 4096));
    EXPECT(buffer.validate_backing_size().is_error());
}

// These truncation tests are Linux-only: macOS refuses to resize a shared memory object once its
// size is set, so a truncated backing file cannot be produced there.
TEST_CASE(validate_backing_size_rejects_a_truncated_backing_file)
{
    auto const page_size = static_cast<size_t>(PAGE_SIZE);
    auto buffer = MUST(Core::AnonymousBuffer::create_from_anon_fd(create_unsealed_memfd(2 * page_size, MFD_ALLOW_SEALING), 2 * page_size));
    EXPECT_EQ(ftruncate(buffer.fd(), static_cast<off_t>(page_size)), 0);
    // The mapping is deliberately never touched from here on: its second page no longer has backing.
    EXPECT(buffer.validate_backing_size().is_error());
}

TEST_CASE(validate_backing_size_rejects_a_claim_larger_than_the_backing_file)
{
    auto original = MUST(Core::AnonymousBuffer::create_with_size(64));
    auto fd = MUST(Core::System::dup(original.fd()));
    auto oversized = MUST(Core::AnonymousBuffer::create_from_anon_fd(fd, 128));
    EXPECT(oversized.validate_backing_size().is_error());
}

TEST_CASE(a_sealed_buffer_cannot_be_truncated)
{
    auto const page_size = static_cast<size_t>(PAGE_SIZE);
    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(2 * page_size));
    EXPECT(ftruncate(buffer.fd(), static_cast<off_t>(page_size)) < 0);
    EXPECT(!buffer.validate_backing_size().is_error());
}
#endif
