/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/ScopeGuard.h>
#include <AK/Time.h>
#include <LibCore/File.h>
#include <LibCore/Process.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/HandleBroker.h>
#include <LibIPC/HandleBrokerServer.h>
#include <LibIPC/Transport.h>
#include <LibTest/TestCase.h>

#include <AK/Windows.h>

// The Browser serves its handle broker to every process it spawns, each over a channel of its own. These tests serve
// the broker of the test to the test itself, over such a channel, and ask it what a helper asks the Browser.

namespace {

struct ServedProcess {
    // NB: The client hangs up before the server stops serving.
    NonnullOwnPtr<IPC::HandleBrokerServer> server;
    NonnullOwnPtr<IPC::HandleBrokerClient> client;
};

}

static ServedProcess serve_this_process(RefPtr<Core::ProcessFileAccess const> files = nullptr)
{
    HANDLE this_process = nullptr;
    VERIFY(DuplicateHandle(GetCurrentProcess(), GetCurrentProcess(), GetCurrentProcess(), &this_process, 0, FALSE, DUPLICATE_SAME_ACCESS));
    auto process = Core::Handle::adopt(this_process);

    auto channel = MUST(Core::System::duplex_pipe());
    auto server = IPC::HandleBrokerServer::create();
    server->add_child(process, move(channel[0]), move(files));
    return { move(server), MUST(IPC::HandleBrokerClient::create(to_fd(channel[1].release()))) };
}

namespace {

// What stands in for the sandbox of the served process: it lets the process read one file, and keeps what the broker
// asked it. The broker asks on a thread of its own, while the test waits for its answer.
class OneReadableFile final : public Core::ProcessFileAccess {
public:
    explicit OneReadableFile(ByteString path)
        : m_path(move(path))
    {
    }

    virtual ErrorOr<Core::Handle> open(StringView path, Core::AccessBroker::File file) const override
    {
        m_asked_for = path;
        m_asked_for_its = file;
        if (path != m_path)
            return Error::from_errno(EACCES);
        auto opened_file = TRY(Core::File::open(m_path, Core::File::OpenMode::Read));
        return opened_file->leak_handle();
    }

    ByteString const& asked_for() const { return m_asked_for; }
    Core::AccessBroker::File asked_for_its() const { return m_asked_for_its; }

private:
    ByteString m_path;
    mutable ByteString m_asked_for;
    mutable Core::AccessBroker::File m_asked_for_its { Core::AccessBroker::File::Contents };
};

}

static ByteString path_of_a_new_file(StringView contents)
{
    auto path = ByteString::formatted("{}\\TestHandleBrokerWindows-{}.txt", Core::StandardPaths::tempfile_directory(), Core::System::getpid());
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Write));
    MUST(file->write_until_depleted(contents.bytes()));
    return path;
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
    auto one = MUST(IPC::Transport::adopt_pipe(move(ends[0])));
    auto other = MUST(IPC::Transport::adopt_pipe(move(ends[1])));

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
    auto read_end = MUST(Core::File::adopt_handle(move(ends[0]), Core::File::OpenMode::Read));
    auto write_end = MUST(Core::File::adopt_handle(move(ends[1]), Core::File::OpenMode::Write));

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
    // No end is handed out twice, as each belongs to one transport.
    Array ends { first[0].native(), first[1].native(), second[0].native(), second[1].native() };
    for (size_t i = 0; i < ends.size(); ++i) {
        for (size_t j = i + 1; j < ends.size(); ++j)
            EXPECT_NE(ends[i], ends[j]);
    }
}

TEST_CASE(a_served_process_is_opened_a_file_that_its_sandbox_lets_it_read)
{
    auto path = path_of_a_new_file("what the file holds"sv);
    ScopeGuard remove_file = [&] { DeleteFileW(MUST(to_wide_string(path)).data()); };
    auto files = make_ref_counted<OneReadableFile>(path);
    auto served = serve_this_process(files);

    auto file = MUST(Core::File::adopt_handle(MUST(served.client->open_file(path, Core::AccessBroker::File::Contents)), Core::File::OpenMode::Read));
    auto contents = MUST(file->read_until_eof());
    EXPECT_EQ(StringView { contents.bytes() }, "what the file holds"sv);
    EXPECT_EQ(files->asked_for(), path);
    EXPECT_EQ(files->asked_for_its(), Core::AccessBroker::File::Contents);

    // The sandbox is told what the file is opened for, so that the handle allows no more than that.
    auto attributes = MUST(Core::File::adopt_handle(MUST(served.client->open_file(path, Core::AccessBroker::File::Attributes)), Core::File::OpenMode::Read));
    EXPECT_EQ(files->asked_for_its(), Core::AccessBroker::File::Attributes);
}

TEST_CASE(a_served_process_is_refused_a_file_that_its_sandbox_does_not_let_it_read)
{
    auto path = path_of_a_new_file("what the file holds"sv);
    ScopeGuard remove_file = [&] { DeleteFileW(MUST(to_wide_string(path)).data()); };
    auto served = serve_this_process(make_ref_counted<OneReadableFile>(ByteString::formatted("{}.other", path)));

    auto file = served.client->open_file(path, Core::AccessBroker::File::Contents);
    EXPECT(file.is_error());
    if (file.is_error())
        EXPECT_EQ(file.error().code(), EACCES);
}

TEST_CASE(a_served_process_that_is_in_no_sandbox_is_opened_no_file)
{
    // A process that is in no sandbox opens its own files, so the broker is not how it gets one.
    auto path = path_of_a_new_file("what the file holds"sv);
    ScopeGuard remove_file = [&] { DeleteFileW(MUST(to_wide_string(path)).data()); };
    auto served = serve_this_process();

    auto file = served.client->open_file(path, Core::AccessBroker::File::Contents);
    EXPECT(file.is_error());
    if (file.is_error())
        EXPECT_EQ(file.error().code(), EACCES);
}

TEST_CASE(the_broker_is_asked_for_a_file_by_where_it_is_from_the_root)
{
    // A path that starts in the directory of the process means nothing to the Browser, which is in another one.
    auto files = make_ref_counted<OneReadableFile>("nothing"sv);
    auto served = serve_this_process(files);

    (void)served.client->open_file("a-directory\\..\\a-file.txt"sv, Core::AccessBroker::File::Contents);
    auto expected_path = ByteString::formatted("{}\\a-file.txt", MUST(Core::System::getcwd()).replace("/"sv, "\\"sv, ReplaceMode::All));
    EXPECT_EQ(files->asked_for(), expected_path);
}

TEST_CASE(a_served_process_is_opened_the_device_that_sockets_are_polled_through)
{
    auto served = serve_this_process();
    auto poller = MUST(served.client->open_socket_poller());

    // An event loop has what it polls through tell its completion port of the sockets that are ready.
    auto* completion_port = CreateIoCompletionPort(INVALID_HANDLE_VALUE, nullptr, 0, 1);
    VERIFY(completion_port);
    ScopeGuard close_completion_port = [&] { CloseHandle(completion_port); };
    EXPECT(CreateIoCompletionPort(poller.native(), completion_port, 0, 0) != nullptr);
}

TEST_CASE(a_value_that_is_no_handle_is_not_parked)
{
    auto served = serve_this_process();

    // The system reads these two values as the process and the thread that hold them. A copy of the first would be a
    // handle to the whole process, for whoever redeems the token.
    for (auto* pseudo_handle : { GetCurrentProcess(), GetCurrentThread() }) {
        Vector<IPC::Attachment> attachments;
        attachments.append(MUST(IPC::Attachment::adopt_native(reinterpret_cast<uintptr_t>(pseudo_handle), to_underlying(IPC::Attachment::Kind::Handle))));
        auto token = served.client->park(1, move(attachments));
        EXPECT(token.is_error());
        if (token.is_error())
            EXPECT_EQ(token.error().code(), EBADF);
    }
}
