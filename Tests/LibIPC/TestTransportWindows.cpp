/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <AK/Time.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Socket.h>
#include <LibCore/System.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/Transport.h>
#include <LibTest/TestCase.h>

using namespace AK::TimeLiterals;

static void spin_until(Core::EventLoop& loop, Function<bool()> condition, AK::Duration timeout = 10000_ms)
{
    i64 const timeout_ms = timeout.to_milliseconds();
    for (i64 elapsed_ms = 0; elapsed_ms < timeout_ms; elapsed_ms += 5) {
        (void)loop.pump(Core::EventLoop::WaitMode::PollForEvents);
        if (condition())
            return;
        MUST(Core::System::sleep_ms(5));
    }

    FAIL("Timed out waiting for condition");
}

static IPC::MessageDataType payload_of_size(size_t size, u8 tag)
{
    IPC::MessageDataType payload;
    payload.resize(size);
    memset(payload.data(), tag, size);
    return payload;
}

static void post(IPC::Transport& transport, IPC::MessageDataType payload)
{
    Vector<IPC::Attachment> attachments;
    MUST(transport.post_message(move(payload), attachments));
}

struct ReceivedMessages {
    Vector<ByteBuffer> payloads;
    Vector<IPC::Attachment> attachments;
};

static ReceivedMessages receive(IPC::Transport& transport, size_t count)
{
    ReceivedMessages received;
    auto deadline = MonotonicTime::now() + AK::Duration::from_seconds(20);
    while (received.payloads.size() < count && MonotonicTime::now() < deadline) {
        transport.wait_until_readable(deadline);
        (void)transport.read_as_many_messages_as_possible_without_blocking([&](auto&& message) {
            received.payloads.append(MUST(ByteBuffer::copy(message.bytes.bytes())));
            while (!message.attachments.is_empty())
                received.attachments.append(message.attachments.dequeue());
        });
    }
    return received;
}

TEST_CASE(messages_reach_the_read_hook_in_order)
{
    Core::EventLoop loop;
    auto pair = MUST(IPC::Transport::create_paired());
    IGNORE_USE_IN_ESCAPING_LAMBDA auto receiver = MUST(pair.remote_handle.create_transport());

    IGNORE_USE_IN_ESCAPING_LAMBDA Vector<u8> received;
    receiver->set_up_read_hook([&] {
        (void)receiver->read_as_many_messages_as_possible_without_blocking([&](auto&& message) {
            received.append(message.bytes.bytes()[0]);
        });
    });

    for (u8 i = 0; i < 50; ++i)
        post(*pair.local, payload_of_size(1, i));
    spin_until(loop, [&] { return received.size() == 50; });
    for (u8 i = 0; i < 50; ++i)
        EXPECT_EQ(received[i], i);
}

TEST_CASE(posts_do_not_block_when_both_peers_stop_reading)
{
    auto pair = MUST(IPC::Transport::create_paired());
    auto remote = MUST(pair.remote_handle.create_transport());

    for (u8 i = 0; i < 8; ++i) {
        post(*pair.local, payload_of_size(900 * KiB, i));
        post(*remote, payload_of_size(900 * KiB, i));
    }
    post(*pair.local, payload_of_size(3 * MiB, 9));
    post(*remote, payload_of_size(3 * MiB, 9));

    for (auto* transport : { pair.local.ptr(), remote.ptr() }) {
        auto payloads = receive(*transport, 9).payloads;
        EXPECT_EQ(payloads.size(), 9u);
        for (size_t i = 0; i < min(payloads.size(), 8uz); ++i) {
            EXPECT_EQ(payloads[i].size(), 900 * KiB);
            EXPECT_EQ(payloads[i][0], static_cast<u8>(i));
        }
        if (payloads.size() == 9) {
            EXPECT_EQ(payloads[8].size(), 3 * MiB);
            EXPECT_EQ(payloads[8][3 * MiB - 1], 9);
        }
    }
}

TEST_CASE(attachments_arrive_through_the_handle_broker)
{
    auto pair = MUST(IPC::Transport::create_paired());
    auto receiver = MUST(pair.remote_handle.create_transport());

    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(16));
    memset(buffer.data<u8>(), 'W', 16);
    Vector<IPC::Attachment> attachments;
    attachments.append(IPC::Attachment::from_handle(MUST(buffer.handle().duplicate())));
    MUST(pair.local->post_message(payload_of_size(1, 1), attachments));

    auto received = receive(*receiver, 1);
    EXPECT_EQ(received.payloads.size(), 1u);
    EXPECT_EQ(received.attachments.size(), 1u);
    if (received.attachments.is_empty())
        return;
    auto section = MUST(Core::AnonymousBuffer::create_from_handle(received.attachments[0].release_handle(), 16));
    EXPECT_EQ(section.bytes()[15], 'W');
}

TEST_CASE(attachments_keep_their_kind_through_the_handle_broker)
{
    auto pair = MUST(IPC::Transport::create_paired());
    auto receiver = MUST(pair.remote_handle.create_transport());

    auto pipe = MUST(Core::System::pipe2(O_CLOEXEC));
    auto sockets = MUST(Core::System::socketpair(AF_LOCAL, SOCK_STREAM, 0));
    Vector<IPC::Attachment> attachments;
    attachments.append(IPC::Attachment::from_handle(move(pipe[1])));
    attachments.append(IPC::Attachment::from_handle(move(pipe[0])));
    attachments.append(IPC::Attachment::from_socket(move(sockets[1])));
    MUST(pair.local->post_message(payload_of_size(1, 1), attachments));

    auto received = receive(*receiver, 1);
    EXPECT_EQ(received.attachments.size(), 3u);
    if (received.attachments.size() != 3)
        return;
    EXPECT(received.attachments[0].kind() == IPC::Attachment::Kind::Handle);
    EXPECT(received.attachments[1].kind() == IPC::Attachment::Kind::OverlappedHandle);
    EXPECT(received.attachments[2].kind() == IPC::Attachment::Kind::Socket);

    auto socket = received.attachments[2].release_socket();
    EXPECT(socket.is_valid());
    MUST(Core::System::send(sockets[0].native(), "x"sv.bytes(), 0));
    char byte = 0;
    EXPECT_EQ(MUST(Core::System::recv(socket.native(), { &byte, 1 }, 0)), 1u);
    EXPECT_EQ(byte, 'x');
}

TEST_CASE(a_transport_that_disconnects_when_the_peer_stops_reading_refuses_a_post_that_must_wait)
{
    auto handles = MUST(Core::System::duplex_pipe());
    auto transport = MUST(IPC::Transport::adopt_pipe(move(handles[0])));
    transport->set_disconnects_when_peer_stops_reading(true);

    bool refused = false;
    for (size_t i = 0; i < 4 && !refused; ++i) {
        Vector<IPC::Attachment> attachments;
        refused = transport->post_message(payload_of_size(900 * KiB, 1), attachments).is_error();
    }
    EXPECT(refused);
    EXPECT(!transport->is_open());
}

TEST_CASE(socket_transports_carry_messages)
{
    auto sockets = MUST(Core::System::socketpair(AF_LOCAL, SOCK_STREAM, 0));
    auto sender = MUST(IPC::Transport::from_socket(MUST(Core::LocalSocket::adopt(move(sockets[0])))));
    auto receiver = MUST(IPC::Transport::from_socket(MUST(Core::LocalSocket::adopt(move(sockets[1])))));

    post(*sender, payload_of_size(10, 1));
    post(*sender, payload_of_size(2 * MiB, 2));
    auto payloads = receive(*receiver, 2).payloads;
    EXPECT_EQ(payloads.size(), 2u);
    if (payloads.size() == 2) {
        EXPECT_EQ(payloads[0].size(), 10u);
        EXPECT_EQ(payloads[1].size(), 2 * MiB);
    }
}

TEST_CASE(a_released_transport_hands_its_peer_over)
{
    auto pair = MUST(IPC::Transport::create_paired());
    OwnPtr<IPC::Transport> remote = MUST(pair.remote_handle.create_transport());
    auto handle = MUST(remote->release_for_transfer());
    remote.clear();
    auto successor = MUST(handle.create_transport());

    post(*pair.local, payload_of_size(4, 7));
    EXPECT_EQ(receive(*successor, 1).payloads.size(), 1u);
    post(*successor, payload_of_size(4, 8));
    EXPECT_EQ(receive(*pair.local, 1).payloads.size(), 1u);
}

TEST_CASE(the_peer_closing_ends_the_messages)
{
    auto pair = MUST(IPC::Transport::create_paired());
    OwnPtr<IPC::Transport> remote = MUST(pair.remote_handle.create_transport());
    post(*remote, payload_of_size(4, 1));
    remote.clear();

    size_t message_count = 0;
    auto should_shutdown = IPC::Transport::ShouldShutdown::No;
    auto deadline = MonotonicTime::now() + AK::Duration::from_seconds(10);
    while (should_shutdown == IPC::Transport::ShouldShutdown::No && MonotonicTime::now() < deadline) {
        pair.local->wait_until_readable(deadline);
        should_shutdown = pair.local->read_as_many_messages_as_possible_without_blocking([&](auto&&) {
            ++message_count;
        });
    }
    EXPECT_EQ(message_count, 1u);
    EXPECT(should_shutdown == IPC::Transport::ShouldShutdown::Yes);
    EXPECT(!pair.local->is_open());
}
