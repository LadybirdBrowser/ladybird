/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <LibCore/Handle.h>
#include <LibCore/SocketAddress.h>
#include <LibCore/System.h>
#include <LibTest/TestCase.h>

#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#else
#    include <fcntl.h>
#    include <sys/socket.h>
#endif

static Array<Core::Handle, 2> create_pipe()
{
    auto fds = MUST(Core::System::pipe2(O_CLOEXEC));
#if defined(AK_OS_WINDOWS)
    return { Core::Handle::adopt(to_handle(fds[0]), Core::Handle::IO::Overlapped), Core::Handle::adopt(to_handle(fds[1])) };
#else
    return { Core::Handle::adopt(fds[0]), Core::Handle::adopt(fds[1]) };
#endif
}

static Array<Core::SocketHandle, 2> create_socket_pair()
{
    int fds[2] {};
    MUST(Core::System::socketpair(AF_LOCAL, SOCK_STREAM, 0, fds));
    return { Core::SocketHandle::adopt(fds[0]), Core::SocketHandle::adopt(fds[1]) };
}

static bool is_open(Core::Handle::NativeType native)
{
#if defined(AK_OS_WINDOWS)
    DWORD flags = 0;
    return GetHandleInformation(native, &flags);
#else
    return fcntl(native, F_GETFD) != -1;
#endif
}

static bool is_open_socket(Core::SocketHandle::NativeType native)
{
#if defined(AK_OS_WINDOWS)
    int type = 0;
    int length = sizeof(type);
    return getsockopt(native, SOL_SOCKET, SO_TYPE, reinterpret_cast<char*>(&type), &length) == 0;
#else
    return fcntl(native, F_GETFD) != -1;
#endif
}

TEST_CASE(default_constructed_handles_are_invalid)
{
    Core::Handle handle;
    EXPECT(!handle.is_valid());
    EXPECT(handle.duplicate().is_error());

    Core::SocketHandle socket;
    EXPECT(!socket.is_valid());
    EXPECT(socket.duplicate().is_error());
}

TEST_CASE(handle_closes_what_it_owns)
{
    auto pipe = create_pipe();
    auto native = pipe[0].native();
    EXPECT(pipe[0].is_valid());
    EXPECT(is_open(native));

    pipe[0].close();
    EXPECT(!pipe[0].is_valid());
    EXPECT(!is_open(native));

    native = pipe[1].native();
    {
        auto owner = move(pipe[1]);
        EXPECT(!pipe[1].is_valid());
        EXPECT(owner.is_valid());
        EXPECT(is_open(native));
    }
    EXPECT(!is_open(native));
}

TEST_CASE(handle_assigned_over_closes_what_it_owned)
{
    auto first = create_pipe();
    auto second = create_pipe();
    auto replaced = first[0].native();
    auto kept = second[0].native();

    first[0] = move(second[0]);
    EXPECT(!is_open(replaced));
    EXPECT(is_open(kept));
    EXPECT_EQ(first[0].native(), kept);
    EXPECT(!second[0].is_valid());
}

TEST_CASE(released_handle_stays_open)
{
    auto pipe = create_pipe();
    auto native = pipe[0].release();
    EXPECT(!pipe[0].is_valid());
    EXPECT(is_open(native));

    auto readopted = Core::Handle::adopt(native);
    EXPECT_EQ(readopted.native(), native);
}

TEST_CASE(duplicate_outlives_the_original)
{
    auto pipe = create_pipe();
    auto duplicate = TRY_OR_FAIL(pipe[0].duplicate());
    EXPECT_NE(duplicate.native(), pipe[0].native());

    pipe[0].close();
    EXPECT(is_open(duplicate.native()));
}

#if defined(AK_OS_WINDOWS)

TEST_CASE(invalid_handle_value_is_not_adopted)
{
    auto handle = Core::Handle::adopt(INVALID_HANDLE_VALUE);
    EXPECT(!handle.is_valid());
    EXPECT(handle.native() == nullptr);
}

TEST_CASE(handle_keeps_how_it_was_opened)
{
    auto pipe = create_pipe();
    EXPECT(pipe[0].is_overlapped());
    EXPECT(!pipe[1].is_overlapped());

    auto duplicate = TRY_OR_FAIL(pipe[0].duplicate());
    EXPECT(duplicate.is_overlapped());

    auto moved = move(pipe[0]);
    EXPECT(moved.is_overlapped());
    EXPECT(!pipe[0].is_overlapped());
}

#endif

TEST_CASE(socket_handle_closes_what_it_owns)
{
    auto sockets = create_socket_pair();
    auto native = sockets[0].native();
    EXPECT(sockets[0].is_valid());
    EXPECT(is_open_socket(native));

    sockets[0].close();
    EXPECT(!sockets[0].is_valid());
    EXPECT(!is_open_socket(native));

    native = sockets[1].native();
    {
        auto owner = move(sockets[1]);
        EXPECT(!sockets[1].is_valid());
        EXPECT(is_open_socket(native));
    }
    EXPECT(!is_open_socket(native));
}

TEST_CASE(released_socket_handle_stays_open)
{
    auto sockets = create_socket_pair();
    auto native = sockets[0].release();
    EXPECT(!sockets[0].is_valid());
    EXPECT(is_open_socket(native));

    auto readopted = Core::SocketHandle::adopt(native);
    EXPECT_EQ(readopted.native(), native);
}

TEST_CASE(socket_duplicate_outlives_the_original)
{
    auto sockets = create_socket_pair();
    auto duplicate = TRY_OR_FAIL(sockets[0].duplicate());
    EXPECT_NE(duplicate.native(), sockets[0].native());

    sockets[0].close();
    EXPECT(is_open_socket(duplicate.native()));
}
