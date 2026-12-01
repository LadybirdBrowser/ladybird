/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/ScopeGuard.h>
#include <AK/Time.h>
#include <LibCore/File.h>
#include <LibCore/System.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/HandleBroker.h>
#include <LibIPC/HandleBrokerServer.h>
#include <LibIPC/Transport.h>
#include <LibTest/TestCase.h>

// The Browser serves its handle broker to every process it spawns, each over a channel of its own. These tests serve
// the broker of the test to the test itself, over such a channel, and ask it what a helper asks the Browser.

namespace {

struct ServedProcess {
    // NB: The client hangs up before the server stops serving.
    NonnullOwnPtr<IPC::HandleBrokerServer> server;
    NonnullOwnPtr<IPC::HandleBrokerClient> client;
};

}

static ServedProcess serve_this_process()
{
    auto channel = MUST(Core::System::duplex_pipe());
    auto server = IPC::HandleBrokerServer::create();
    server->add_child(Core::System::getpid(), channel[0]);
    return { move(server), MUST(IPC::HandleBrokerClient::create(channel[1])) };
}

static ByteBuffer receive_one_message(IPC::Transport& transport)
{
    ByteBuffer received;
    auto deadline = MonotonicTime::now() + AK::Duration::from_seconds(20);
    while (received.is_empty() && MonotonicTime::now() < deadline) {
        transport.wait_until_readable(deadline);
        (void)transport.read_as_many_messages_as_possible_without_blocking([&](auto&& message) {
            received = MUST(ByteBuffer::copy(message.bytes.bytes()));
        });
    }
    return received;
}

TEST_CASE(a_served_process_is_made_the_pipe_that_connects_two_transports)
{
    auto served = serve_this_process();
    auto ends = MUST(served.client->make_pipe(IPC::HandleBroker::Pipe::Duplex));
    auto one = MUST(IPC::Transport::adopt_fd(ends[0]));
    auto other = MUST(IPC::Transport::adopt_fd(ends[1]));

    // What either end is told reaches the other.
    Vector<IPC::Attachment> attachments;
    IPC::MessageDataType ping;
    ping.append("ping"sv.bytes().data(), 4);
    MUST(one->post_message(move(ping), attachments));
    auto received_by_other = receive_one_message(*other);
    EXPECT_EQ(StringView { received_by_other.bytes() }, "ping"sv);

    IPC::MessageDataType pong;
    pong.append("pong"sv.bytes().data(), 4);
    MUST(other->post_message(move(pong), attachments));
    auto received_by_one = receive_one_message(*one);
    EXPECT_EQ(StringView { received_by_one.bytes() }, "pong"sv);
}

TEST_CASE(a_served_process_is_made_the_pipe_that_a_transport_wakes_its_reader_through)
{
    auto served = serve_this_process();
    auto ends = MUST(served.client->make_pipe(IPC::HandleBroker::Pipe::ReadNotification));
    auto read_end = MUST(Core::File::adopt_fd(ends[0], Core::File::OpenMode::Read));
    auto write_end = MUST(Core::File::adopt_fd(ends[1], Core::File::OpenMode::Write));

    // What is written to the second end is read from the first.
    MUST(write_end->write_until_depleted("!"sv.bytes()));
    Array<u8, 8> buffer {};
    EXPECT_EQ(StringView { MUST(read_end->read_some(buffer)) }, "!"sv);

    // Once the second end has closed, there is nothing more to read.
    write_end->close();
    EXPECT_EQ(MUST(read_end->read_some(buffer)).size(), 0u);
}

TEST_CASE(a_served_process_gets_pipes_of_its_own)
{
    auto served = serve_this_process();
    auto first = MUST(served.client->make_pipe(IPC::HandleBroker::Pipe::Duplex));
    auto second = MUST(served.client->make_pipe(IPC::HandleBroker::Pipe::Duplex));
    ScopeGuard close_ends = [&] {
        for (auto end : { first[0], first[1], second[0], second[1] })
            MUST(Core::System::close(end));
    };

    // No end is handed out twice, as each belongs to one transport.
    Array ends { first[0], first[1], second[0], second[1] };
    for (size_t i = 0; i < ends.size(); ++i) {
        for (size_t j = i + 1; j < ends.size(); ++j)
            EXPECT_NE(ends[i], ends[j]);
    }
}
