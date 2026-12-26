/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The generated headers come first, so that they declare their codecs before anything else in LibIPC is seen.
#include <RustConnectionClientEndpoint.h>
#include <RustConnectionServerEndpoint.h>

#include <AK/NumericLimits.h>
#include <AK/Vector.h>
#include <LibCore/EventLoop.h>
#include <LibCore/System.h>
#include <LibIPC/ConnectionToServer.h>
#include <LibIPC/Limits.h>
#include <LibIPC/Transport.h>
#include <LibTest/TestCase.h>

// Starts the Rust endpoint of RustEchoServer/src/connection_peer.rs, which serves RustConnectionServer on a
// libipc_rust::Connection, and returns this end of a transport to it.
#if defined(AK_OS_MACOS) || defined(AK_OS_IOS)
extern "C" void rust_connection_peer_serve(mach_port_t receive_right, mach_port_t send_right);

static NonnullOwnPtr<IPC::Transport> start_peer()
{
    auto our_receive_right = MUST(Core::MachPort::create_with_right(Core::MachPort::PortRight::Receive));
    auto peer_send_right = MUST(our_receive_right.insert_right(Core::MachPort::MessageRight::MakeSend));
    auto peer_receive_right = MUST(Core::MachPort::create_with_right(Core::MachPort::PortRight::Receive));
    auto our_send_right = MUST(peer_receive_right.insert_right(Core::MachPort::MessageRight::MakeSend));
    IPC::Transport::raise_receive_queue_limit(peer_receive_right);
    rust_connection_peer_serve(peer_receive_right.release(), peer_send_right.release());
    return MUST(IPC::Transport::create(move(our_receive_right), move(our_send_right)));
}
#elif defined(AK_OS_WINDOWS)
extern "C" void rust_connection_peer_serve(void* handle);

static NonnullOwnPtr<IPC::Transport> start_peer()
{
    auto handles = MUST(Core::System::duplex_pipe());
    rust_connection_peer_serve(handles[1].release());
    return MUST(IPC::Transport::adopt_pipe(move(handles[0])));
}
#else
extern "C" void rust_connection_peer_serve(int socket_fd);

static NonnullOwnPtr<IPC::Transport> start_peer()
{
    auto sockets = MUST(Core::System::socketpair(AF_LOCAL, SOCK_STREAM | SOCK_CLOEXEC, 0));
    rust_connection_peer_serve(sockets[1].release());
    return MUST(IPC::Transport::adopt_fd(sockets[0].release()));
}
#endif

namespace {

struct DoubledNumber {
    u32 number { 0 };
    u32 doubled { 0 };
};

class ConnectionToRust final : public IPC::ConnectionToServer<RustConnectionClientEndpoint, RustConnectionServerEndpoint> {
    C_OBJECT(ConnectionToRust);

public:
    Vector<u32> numbers_asked_to_double;
    Vector<DoubledNumber> numbers_doubled_through_client;
    size_t die_count { 0 };

private:
    explicit ConnectionToRust(NonnullOwnPtr<IPC::Transport> transport)
        : IPC::ConnectionToServer<RustConnectionClientEndpoint, RustConnectionServerEndpoint>(*this, move(transport))
    {
    }

    virtual void die() override { die_count++; }

    virtual Messages::RustConnectionClient::DoubleNumberResponse double_number(u32 number) override
    {
        numbers_asked_to_double.append(number);
        return Messages::RustConnectionClient::DoubleNumberResponse { number * 2 };
    }

    virtual void did_double_through_client(u32 number, u32 doubled) override
    {
        numbers_doubled_through_client.append({ number, doubled });
    }
};

}

TEST_CASE(rust_answers_a_synchronous_request_of_cpp)
{
    Core::EventLoop loop;
    auto connection = ConnectionToRust::construct(start_peer());
    EXPECT_EQ(connection->add(1, 2), 3u);
    EXPECT_EQ(connection->add(40, 2), 42u);
}

TEST_CASE(cpp_answers_a_synchronous_request_of_rust)
{
    Core::EventLoop loop;
    auto connection = ConnectionToRust::construct(start_peer());
    connection->async_double_through_client(21);
    loop.spin_until([&] { return !connection->numbers_doubled_through_client.is_empty(); });

    EXPECT_EQ(connection->numbers_asked_to_double, Vector<u32> { 21 });
    EXPECT_EQ(connection->numbers_doubled_through_client.size(), 1uz);
    EXPECT_EQ(connection->numbers_doubled_through_client[0].number, 21u);
    EXPECT_EQ(connection->numbers_doubled_through_client[0].doubled, 42u);

    // The response to Rust's request did not pass for the response to one of ours, nor the other way around.
    EXPECT_EQ(connection->add(2, 3), 5u);
    EXPECT(connection->is_open());
}

TEST_CASE(rust_handles_what_cpp_posts_before_a_synchronous_request)
{
    Core::EventLoop loop;
    auto connection = ConnectionToRust::construct(start_peer());
    for (u32 number = 0; number < 100; number++)
        connection->async_note(number);
    EXPECT_EQ(connection->add(1, 1), 2u);
    EXPECT(connection->is_open());
}

TEST_CASE(a_rust_connection_closing_ends_the_cpp_connection)
{
    Core::EventLoop loop;
    auto connection = ConnectionToRust::construct(start_peer());
    connection->async_stop();
    loop.spin_until([&] { return connection->die_count > 0; });
    EXPECT_EQ(connection->die_count, 1uz);
    EXPECT(!connection->is_open());
}

TEST_CASE(a_message_that_a_rust_handler_refuses_ends_the_cpp_connection)
{
    Core::EventLoop loop;
    auto connection = ConnectionToRust::construct(start_peer());
    connection->async_note(NumericLimits<u32>::max());
    loop.spin_until([&] { return connection->die_count > 0; });
    EXPECT_EQ(connection->die_count, 1uz);
}

TEST_CASE(a_response_of_rust_that_is_too_big_to_send_fails_the_request)
{
    using Messages::RustConnectionServer::OpenFiles;
#if !defined(AK_OS_WINDOWS)
    TRY_OR_FAIL(Core::System::set_resource_limits(RLIMIT_NOFILE, 65536));
#endif
    Core::EventLoop loop;
    auto connection = ConnectionToRust::construct(start_peer());

    auto response = connection->send_sync_but_allow_failure<OpenFiles>(2u);
    VERIFY(response);
    EXPECT_EQ(response->files().size(), 2uz);

    EXPECT(!connection->send_sync_but_allow_failure<OpenFiles>(static_cast<u32>(IPC::MAX_MESSAGE_FD_COUNT + 1)));
    EXPECT(connection->is_open());
    EXPECT_EQ(connection->add(2, 3), 5u);
}
