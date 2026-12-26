/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/Atomic.h>
#include <AK/ByteBuffer.h>
#include <AK/ByteReader.h>
#include <AK/ByteString.h>
#include <AK/Function.h>
#include <AK/MemoryStream.h>
#include <AK/NumericLimits.h>
#include <AK/Queue.h>
#include <AK/RefPtr.h>
#include <AK/Vector.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/ElapsedTimer.h>
#include <LibCore/EventLoop.h>
#include <LibIPC/Connection.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibIPC/Limits.h>
#include <LibIPC/Message.h>
#include <LibIPC/Reply.h>
#include <LibIPC/Stub.h>
#include <LibIPC/ThreadSafeMessagePoster.h>
#include <LibIPC/Transport.h>
#include <LibIPC/TransportHandle.h>
#include <LibTest/TestCase.h>
#include <LibThreading/Thread.h>

namespace {

constexpr u32 TEST_MAGIC = 0xCAFEF00D;
constexpr int TARGET_MESSAGE_ID = 1;
constexpr int OTHER_MESSAGE_ID = 2;

class TestMessage final : public IPC::Message {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit TestMessage(int id, u64 sequence = 0, u32 magic = TEST_MAGIC)
        : m_id(id)
        , m_sequence(sequence)
        , m_magic(magic)
    {
    }

    u32 endpoint_magic() const override { return m_magic; }
    int message_id() const override { return m_id; }
    StringView message_name() const override { return "TestMessage"sv; }

    u64 sequence() const { return m_sequence; }

    ErrorOr<IPC::MessageBuffer> encode() const override
    {
        IPC::MessageBuffer buffer;
        IPC::Encoder encoder { buffer };
        TRY(encoder.encode(IPC::MessageHeader { m_magic, m_id }));
        return buffer;
    }

private:
    int m_id { 0 };
    u64 m_sequence { 0 };
    u32 m_magic { TEST_MAGIC };
};

class CountingStub final : public IPC::Stub {
public:
    u32 magic() const override { return TEST_MAGIC; }
    ByteString name() const override { return "CountingStub"; }

    ErrorOr<OwnPtr<IPC::MessageBuffer>> handle(NonnullOwnPtr<IPC::Message> message) override
    {
        ++m_handle_count;
        if (on_message)
            on_message(*message);
        return OwnPtr<IPC::MessageBuffer> {};
    }

    size_t handle_count() const { return m_handle_count; }

    Function<void(IPC::Message const&)> on_message;

private:
    size_t m_handle_count { 0 };
};

class TestConnection final : public IPC::ConnectionBase {
    C_OBJECT(TestConnection);

public:
    using ConnectionBase::drain_messages_from_peer;
    using ConnectionBase::handle_messages;
    using ConnectionBase::MayCancel;
    using ConnectionBase::PeerEOF;
    using ConnectionBase::post_sync_request;
    using ConnectionBase::wait_for_transport_to_become_readable;

    virtual void die() override { ++m_die_count; }
    size_t die_count() const { return m_die_count; }

    virtual void did_lose_peer_during_sync_request() override
    {
        ++m_lost_peer_during_sync_request_count;
        ConnectionBase::did_lose_peer_during_sync_request();
    }
    size_t lost_peer_during_sync_request_count() const { return m_lost_peer_during_sync_request_count; }

    void inject_unprocessed_message(NonnullOwnPtr<IPC::Message> message)
    {
        m_unprocessed_messages.append(move(message));
    }

    OwnPtr<IPC::Message> call_wait_for_specific_endpoint_message_impl(u32 endpoint_magic, int message_id, MayCancel may_cancel = MayCancel::No, Optional<MonotonicTime> deadline = {})
    {
        return wait_for_specific_endpoint_message_impl(endpoint_magic, message_id, may_cancel, deadline);
    }

protected:
    OwnPtr<IPC::Message> try_parse_message(IPC::ReceivedMessageBytes const& received_bytes, Queue<IPC::Attachment>&) override
    {
        auto header = IPC::MessageHeader::read(received_bytes.bytes());
        if (!header.has_value())
            return nullptr;
        return make<TestMessage>(header->message_id);
    }

private:
    TestConnection(IPC::Stub& stub, NonnullOwnPtr<IPC::Transport> transport)
        : IPC::ConnectionBase(stub, move(transport), TEST_MAGIC)
    {
    }

    size_t m_die_count { 0 };
    size_t m_lost_peer_during_sync_request_count { 0 };
};

struct PeerCloseOutcome {
    size_t messages_dispatched { 0 };
    size_t die_count_before_deferred_shutdown { 0 };
    size_t die_count { 0 };
};

// Has the peer send one message and then close its end. Reports what the connection does with that message once it has
// seen the close.
ErrorOr<PeerCloseOutcome> send_one_message_then_close_peer(bool peer_owns_this_process)
{
    Core::EventLoop loop;

    auto pair = TRY(IPC::Transport::create_paired());

    CountingStub stub;
    auto connection = TestConnection::construct(stub, move(pair.local));
    connection->set_peer_owns_this_process(peer_owns_this_process);

    {
        CountingStub peer_stub;
        auto peer = TestConnection::construct(peer_stub, TRY(pair.remote_handle.create_transport()));
        TRY(peer->post_message(TestMessage { OTHER_MESSAGE_ID }));
        peer->transport().close_after_sending_all_pending_messages();
    }

    // Nothing pumps the event loop until the close has been seen, so the message is still queued at that point.
    do {
        connection->wait_for_transport_to_become_readable();
    } while (connection->drain_messages_from_peer() == TestConnection::PeerEOF::No);
    connection->handle_messages();

    PeerCloseOutcome outcome;
    outcome.die_count_before_deferred_shutdown = connection->die_count();

    while (loop.pump(Core::EventLoop::WaitMode::PollForEvents) != 0)
        ;

    outcome.messages_dispatched = stub.handle_count();
    outcome.die_count = connection->die_count();
    return outcome;
}

ByteBuffer patterned_bytes(size_t size, u8 seed)
{
    auto bytes = MUST(ByteBuffer::create_uninitialized(size));
    for (size_t i = 0; i < size; ++i)
        bytes[i] = static_cast<u8>(seed + i % 251);
    return bytes;
}

}

TEST_CASE(taking_unprocessed_messages_includes_the_current_dispatch_batch)
{
    Core::EventLoop loop;
    auto pair = TRY_OR_FAIL(IPC::Transport::create_paired());
    CountingStub stub;
    auto connection = TestConnection::construct(stub, move(pair.local));
    size_t taken_count = 0;
    stub.on_message = [&](IPC::Message const& message) {
        if (message.message_id() != OTHER_MESSAGE_ID)
            return;
        // A synchronous request from this handler can receive more pushes before its
        // response, but older pushes are still waiting in this dispatch batch.
        connection->inject_unprocessed_message(make<TestMessage>(TARGET_MESSAGE_ID, 2));
        auto taken = connection->take_unprocessed_messages(TEST_MAGIC, TARGET_MESSAGE_ID);
        taken_count = taken.size();
        for (size_t i = 0; i < taken.size(); ++i)
            EXPECT_EQ(static_cast<TestMessage const&>(*taken[i]).sequence(), i + 1);
    };
    connection->inject_unprocessed_message(make<TestMessage>(OTHER_MESSAGE_ID));
    connection->inject_unprocessed_message(make<TestMessage>(TARGET_MESSAGE_ID, 1));
    connection->handle_messages();
    EXPECT_EQ(taken_count, 2u);
    EXPECT_EQ(stub.handle_count(), 1u);
    EXPECT(connection->take_unprocessed_messages(TEST_MAGIC, TARGET_MESSAGE_ID).is_empty());
}

TEST_CASE(waiting_for_a_message_takes_it_from_the_current_dispatch_batch)
{
    Core::EventLoop loop;
    auto pair = TRY_OR_FAIL(IPC::Transport::create_paired());
    CountingStub stub;
    auto connection = TestConnection::construct(stub, move(pair.local));
    Optional<u64> taken_sequence;
    stub.on_message = [&](IPC::Message const& message) {
        if (message.message_id() != OTHER_MESSAGE_ID)
            return;
        auto taken = connection->call_wait_for_specific_endpoint_message_impl(TEST_MAGIC, TARGET_MESSAGE_ID, TestConnection::MayCancel::No, MonotonicTime::now() + AK::Duration::from_seconds(1));
        if (taken)
            taken_sequence = static_cast<TestMessage const&>(*taken).sequence();
    };
    connection->inject_unprocessed_message(make<TestMessage>(OTHER_MESSAGE_ID));
    connection->inject_unprocessed_message(make<TestMessage>(TARGET_MESSAGE_ID, 1));
    connection->inject_unprocessed_message(make<TestMessage>(TARGET_MESSAGE_ID, 2));
    connection->handle_messages();
    EXPECT_EQ(taken_sequence, 1u);
    EXPECT_EQ(stub.handle_count(), 2u);
}

TEST_CASE(taking_unprocessed_messages_preserves_nested_batch_order_and_unrelated_messages)
{
    Core::EventLoop loop;
    auto pair = TRY_OR_FAIL(IPC::Transport::create_paired());
    CountingStub stub;
    auto connection = TestConnection::construct(stub, move(pair.local));
    constexpr int nested_message_id = 3;
    constexpr int unrelated_message_id = 4;
    Vector<int> dispatched;
    size_t taken_count = 0;
    stub.on_message = [&](IPC::Message const& message) {
        dispatched.append(message.message_id());
        if (message.message_id() == OTHER_MESSAGE_ID) {
            connection->inject_unprocessed_message(make<TestMessage>(nested_message_id));
            connection->inject_unprocessed_message(make<TestMessage>(TARGET_MESSAGE_ID, 2));
            connection->inject_unprocessed_message(make<TestMessage>(unrelated_message_id));
            connection->handle_messages();
        } else if (message.message_id() == nested_message_id) {
            connection->inject_unprocessed_message(make<TestMessage>(TARGET_MESSAGE_ID, 3));
            connection->inject_unprocessed_message(make<TestMessage>(TARGET_MESSAGE_ID, 4, TEST_MAGIC + 1));
            auto taken = connection->take_unprocessed_messages(TEST_MAGIC, TARGET_MESSAGE_ID);
            taken_count = taken.size();
            for (size_t i = 0; i < taken.size(); ++i)
                EXPECT_EQ(static_cast<TestMessage const&>(*taken[i]).sequence(), i + 1);
        }
    };
    connection->inject_unprocessed_message(make<TestMessage>(OTHER_MESSAGE_ID));
    connection->inject_unprocessed_message(make<TestMessage>(TARGET_MESSAGE_ID, 1));
    connection->inject_unprocessed_message(make<TestMessage>(unrelated_message_id));
    connection->handle_messages();
    EXPECT_EQ(taken_count, 3u);
    EXPECT_EQ(dispatched, (Vector<int> { OTHER_MESSAGE_ID, nested_message_id, unrelated_message_id, unrelated_message_id }));
    auto other_endpoint = connection->take_unprocessed_messages(TEST_MAGIC + 1, TARGET_MESSAGE_ID);
    EXPECT_EQ(other_endpoint.size(), 1u);
    EXPECT(connection->take_unprocessed_messages(TEST_MAGIC, TARGET_MESSAGE_ID).is_empty());
}

TEST_CASE(shutdown_stops_current_dispatch_batch)
{
    Core::EventLoop loop;
    auto pair = TRY_OR_FAIL(IPC::Transport::create_paired());
    CountingStub stub;
    auto connection = TestConnection::construct(stub, move(pair.local));
    stub.on_message = [&](IPC::Message const& message) {
        if (message.message_id() == OTHER_MESSAGE_ID)
            connection->shutdown();
    };

    connection->inject_unprocessed_message(make<TestMessage>(OTHER_MESSAGE_ID));
    connection->inject_unprocessed_message(make<TestMessage>(TARGET_MESSAGE_ID));
    connection->handle_messages();

    EXPECT_EQ(stub.handle_count(), 1u);
    EXPECT_EQ(connection->die_count(), 1u);
    EXPECT(!connection->is_open());
}

TEST_CASE(shutdown_discards_pending_messages_from_all_batches)
{
    Core::EventLoop loop;
    auto pair = TRY_OR_FAIL(IPC::Transport::create_paired());
    CountingStub stub;
    auto connection = TestConnection::construct(stub, move(pair.local));

    constexpr int shutdown_message_id = 3;
    constexpr u32 response_endpoint_magic = TEST_MAGIC + 1;
    Vector<int> dispatched;
    stub.on_message = [&](IPC::Message const& message) {
        dispatched.append(message.message_id());
        if (message.message_id() == OTHER_MESSAGE_ID) {
            connection->inject_unprocessed_message(make<TestMessage>(shutdown_message_id));
            connection->inject_unprocessed_message(make<TestMessage>(TARGET_MESSAGE_ID));
            connection->handle_messages();
        } else if (message.message_id() == shutdown_message_id) {
            connection->inject_unprocessed_message(make<TestMessage>(TARGET_MESSAGE_ID));
            connection->inject_unprocessed_message(make<TestMessage>(TARGET_MESSAGE_ID, 0, response_endpoint_magic));
            connection->shutdown();
            EXPECT(connection->take_unprocessed_messages(TEST_MAGIC, TARGET_MESSAGE_ID).is_empty());
            EXPECT(!connection->call_wait_for_specific_endpoint_message_impl(response_endpoint_magic, TARGET_MESSAGE_ID));
        }
    };

    connection->inject_unprocessed_message(make<TestMessage>(OTHER_MESSAGE_ID));
    connection->inject_unprocessed_message(make<TestMessage>(TARGET_MESSAGE_ID));
    connection->handle_messages();

    EXPECT_EQ(dispatched, (Vector<int> { OTHER_MESSAGE_ID, shutdown_message_id }));
}

TEST_CASE(anonymous_buffer_size_uses_64_bits)
{
    constexpr size_t buffer_size = 4096;
    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(buffer_size));

    IPC::MessageBuffer message_buffer;
    IPC::Encoder encoder { message_buffer };
    MUST(encoder.encode(buffer));
    EXPECT_EQ(message_buffer.data().size(), sizeof(bool) + sizeof(u64));

    auto data = message_buffer.take_data();
    FixedMemoryStream stream { data.span() };

    Queue<IPC::Attachment> attachments;
    for (auto& attachment : message_buffer.take_attachments())
        attachments.enqueue(move(attachment));

    IPC::Decoder decoder { stream, attachments };
    auto decoded_buffer = MUST(decoder.decode<Core::AnonymousBuffer>());
    EXPECT_EQ(decoded_buffer.size(), buffer_size);
}

TEST_CASE(payloads_of_any_size_arrive_intact_with_their_attachments)
{
    auto pair = TRY_OR_FAIL(IPC::Transport::create_paired());
    auto receiver = TRY_OR_FAIL(pair.remote_handle.create_transport());

    Array<size_t, 3> payload_sizes { 1 * KiB, 2 * MiB, 65 * MiB };
    for (size_t i = 0; i < payload_sizes.size(); ++i) {
        auto attachment = TRY_OR_FAIL(Core::AnonymousBuffer::create_with_size(sizeof(size_t)));
        *attachment.data<size_t>() = i;

        IPC::MessageBuffer buffer;
        IPC::Encoder encoder { buffer };
        TRY_OR_FAIL(encoder.encode(patterned_bytes(payload_sizes[i], static_cast<u8>(i))));
        TRY_OR_FAIL(encoder.encode(attachment));
        TRY_OR_FAIL(buffer.transfer_message(*pair.local));
    }

    size_t received = 0;
    while (received < payload_sizes.size()) {
        receiver->wait_until_readable();
        auto should_shutdown = receiver->read_as_many_messages_as_possible_without_blocking([&](auto&& message) {
            FixedMemoryStream stream { message.bytes.bytes() };
            IPC::Decoder decoder { stream, message.attachments };
            auto payload = MUST(decoder.decode<ByteBuffer>());
            auto attachment = MUST(decoder.decode<Core::AnonymousBuffer>());
            EXPECT(payload == patterned_bytes(payload_sizes[received], static_cast<u8>(received)));
            EXPECT_EQ(*attachment.data<size_t>(), received);
            EXPECT(message.attachments.is_empty());
            ++received;
        });
        if (should_shutdown == IPC::Transport::ShouldShutdown::Yes)
            break;
    }
    EXPECT_EQ(received, payload_sizes.size());
}

// Regression test for #9582. wait_for_specific_endpoint_message_impl is reachable from any sync IPC call, including
// from inside a constructor whose members are still being initialized (e.g., PageHost's construction issues a sync
// allocate_compositor_context_id IPC call before ConnectionFromClient::m_page_host has been assigned). If the peer
// disconnects before responding, the failure path must not synchronously dispatch unrelated queued messages. That can
// reenter arbitrary handlers from a context where caller state is only partially built.
TEST_CASE(sync_wait_failure_does_not_dispatch_queued_messages)
{
    Core::EventLoop loop;

    auto pair = TRY_OR_FAIL(IPC::Transport::create_paired());

    CountingStub stub;
    auto connection = TestConnection::construct(stub, move(pair.local));

    connection->inject_unprocessed_message(make<TestMessage>(OTHER_MESSAGE_ID));
    // Queue a deferred dispatch before the transport can observe EOF.
    EXPECT_EQ(connection->drain_messages_from_peer(), TestConnection::PeerEOF::No);

    // Hang up the peer before waiting for the response.
    {
        auto hung_up_peer = move(pair.remote_handle);
    }

    auto response = connection->call_wait_for_specific_endpoint_message_impl(TEST_MAGIC, TARGET_MESSAGE_ID);

    EXPECT(!response);
    EXPECT_EQ(stub.handle_count(), 0u);

    // The wait may not shut down if EOF was seen before it started.
    connection->shutdown();
    while (loop.pump(Core::EventLoop::WaitMode::PollForEvents) != 0)
        ;
    EXPECT_EQ(stub.handle_count(), 0u);
}

TEST_CASE(cancelled_thread_does_not_take_a_late_response)
{
    // NB: A canceller stays on its thread until that thread ends.
    auto thread = Threading::Thread::construct("Cancelled"sv, [] -> intptr_t {
        Core::EventLoop loop;

        auto pair = MUST(IPC::Transport::create_paired());

        CountingStub stub;
        auto connection = TestConnection::construct(stub, move(pair.local));

        auto canceller = IPC::SyncRequestCanceller::create();
        EXPECT(!IPC::SyncRequestCanceller::is_installed_on_this_thread());
        canceller->install_on_this_thread();
        EXPECT(IPC::SyncRequestCanceller::is_installed_on_this_thread());
        canceller->cancel();

        // The response to the wait that was cancelled comes in, and the thread then makes a request of the same type.
        connection->inject_unprocessed_message(make<TestMessage>(TARGET_MESSAGE_ID, 0, TEST_MAGIC + 1));
        EXPECT(!connection->call_wait_for_specific_endpoint_message_impl(TEST_MAGIC + 1, TARGET_MESSAGE_ID, TestConnection::MayCancel::Yes));

        connection->handle_messages();
        EXPECT_EQ(stub.handle_count(), 0u);

        connection->shutdown();
        while (loop.pump(Core::EventLoop::WaitMode::PollForEvents) != 0)
            ;
        return 0;
    });
    thread->start();
    TRY_OR_FAIL(thread->join());
}

TEST_CASE(a_wait_without_a_canceller_is_not_registered)
{
    auto thread = Threading::Thread::construct("Uncancellable"sv, [] -> intptr_t {
        auto start = IPC::SyncRequestCanceller::begin_wait_on_this_thread(nullptr, [](void*) { VERIFY_NOT_REACHED(); });
        EXPECT_EQ(start, IPC::SyncRequestCanceller::WaitStart::NoCancellerInstalled);
        return 0;
    });
    thread->start();
    TRY_OR_FAIL(thread->join());
}

TEST_CASE(canceller_interrupts_a_registered_wait_from_another_thread)
{
    // A canceller stays on its thread until that thread ends.
    auto thread = Threading::Thread::construct("Cancelled"sv, [] -> intptr_t {
        auto canceller = IPC::SyncRequestCanceller::create();
        canceller->install_on_this_thread();

        Atomic<size_t> interrupt_count { 0 };
        auto interrupt = [](void* context) {
            (*static_cast<Atomic<size_t>*>(context))++;
        };

        // A wait that is over is not interrupted.
        EXPECT_EQ(IPC::SyncRequestCanceller::begin_wait_on_this_thread(&interrupt_count, interrupt), IPC::SyncRequestCanceller::WaitStart::MayWait);
        IPC::SyncRequestCanceller::end_wait_on_this_thread();

        EXPECT_EQ(IPC::SyncRequestCanceller::begin_wait_on_this_thread(&interrupt_count, interrupt), IPC::SyncRequestCanceller::WaitStart::MayWait);
        auto cancelling_thread = Threading::Thread::construct("Canceller"sv, [canceller] -> intptr_t {
            canceller->cancel();
            return 0;
        });
        cancelling_thread->start();
        MUST(cancelling_thread->join());
        EXPECT_EQ(interrupt_count.load(), 1u);
        IPC::SyncRequestCanceller::end_wait_on_this_thread();

        // The canceller stays cancelled, so no later wait is registered, and none is interrupted.
        EXPECT_EQ(IPC::SyncRequestCanceller::begin_wait_on_this_thread(&interrupt_count, interrupt), IPC::SyncRequestCanceller::WaitStart::AlreadyCancelled);
        canceller->cancel();
        EXPECT_EQ(interrupt_count.load(), 1u);
        return 0;
    });
    thread->start();
    TRY_OR_FAIL(thread->join());
}

TEST_CASE(async_posts_from_many_threads_all_arrive)
{
    Core::EventLoop loop;

    auto pair = TRY_OR_FAIL(IPC::Transport::create_paired());
    auto receiver_transport = TRY_OR_FAIL(pair.remote_handle.create_transport());

    CountingStub sender_stub;
    auto sender = TestConnection::construct(sender_stub, move(pair.local));
    CountingStub receiver_stub;
    auto receiver = TestConnection::construct(receiver_stub, move(receiver_transport));

    constexpr size_t thread_count = 8;
    constexpr size_t messages_per_thread = 250;

    IGNORE_USE_IN_ESCAPING_LAMBDA Atomic<size_t> failed_post_count { 0 };
    Vector<NonnullRefPtr<Threading::Thread>> threads;
    for (size_t i = 0; i < thread_count; i++) {
        auto thread = Threading::Thread::construct("Sender"sv, [&sender = *sender, &failed_post_count]() -> intptr_t {
            for (size_t j = 0; j < messages_per_thread; j++) {
                if (sender.post_message(TestMessage { TARGET_MESSAGE_ID }).is_error())
                    failed_post_count++;
            }
            return 0;
        });
        thread->start();
        threads.append(move(thread));
    }
    for (auto& thread : threads)
        MUST(thread->join());

    auto deadline = Core::ElapsedTimer::start_new();
    while (receiver_stub.handle_count() < thread_count * messages_per_thread && deadline.elapsed_milliseconds() < 10'000)
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);

    EXPECT_EQ(failed_post_count.load(), 0u);
    EXPECT_EQ(receiver_stub.handle_count(), thread_count * messages_per_thread);

    while (loop.pump(Core::EventLoop::WaitMode::PollForEvents) != 0)
        ;
}

TEST_CASE(async_posts_racing_close_are_safe)
{
    Core::EventLoop loop;

    // A live receiver keeps the transport's queue draining, so posts only fail once we shut the
    // connection down ourselves.
    auto pair = TRY_OR_FAIL(IPC::Transport::create_paired());
    auto receiver_transport = TRY_OR_FAIL(pair.remote_handle.create_transport());

    CountingStub stub;
    auto sender = TestConnection::construct(stub, move(pair.local));
    CountingStub receiver_stub;
    auto receiver = TestConnection::construct(receiver_stub, move(receiver_transport));

    constexpr size_t thread_count = 4;
    constexpr size_t posts_per_thread = 2000;

    IGNORE_USE_IN_ESCAPING_LAMBDA Atomic<size_t> successful_post_count { 0 };
    Vector<NonnullRefPtr<Threading::Thread>> threads;
    for (size_t i = 0; i < thread_count; i++) {
        auto thread = Threading::Thread::construct("Sender"sv, [&sender = *sender, &successful_post_count]() -> intptr_t {
            for (size_t j = 0; j < posts_per_thread; j++) {
                if (!sender.post_message(TestMessage { TARGET_MESSAGE_ID }).is_error())
                    successful_post_count++;
            }
            return 0;
        });
        thread->start();
        threads.append(move(thread));
    }

    // Close only once sends are provably in flight, so the shutdown overlaps them.
    auto deadline = Core::ElapsedTimer::start_new();
    while (successful_post_count.load() < 100 && deadline.elapsed_milliseconds() < 10'000)
        ;
    sender->shutdown();

    for (auto& thread : threads)
        MUST(thread->join());

    EXPECT(!sender->is_open());
    EXPECT(sender->post_message(TestMessage { TARGET_MESSAGE_ID }).is_error());

    while (loop.pump(Core::EventLoop::WaitMode::PollForEvents) != 0)
        ;
}

TEST_CASE(messages_sent_before_the_peer_closed_are_dispatched_before_shutdown)
{
    auto outcome = TRY_OR_FAIL(send_one_message_then_close_peer(false));
    EXPECT_EQ(outcome.messages_dispatched, 1u);
    EXPECT_EQ(outcome.die_count_before_deferred_shutdown, 0u);
    EXPECT(outcome.die_count > 0);
}

// A helper process exists only to serve the process that owns it. Once that peer has closed the connection, the
// handlers for whatever it sent before closing would run on a connection that's closed under them. So, the connection
// drops those messages, and shuts down right away.
TEST_CASE(messages_sent_before_a_peer_that_owns_this_process_closed_are_dropped)
{
    auto outcome = TRY_OR_FAIL(send_one_message_then_close_peer(true));
    EXPECT_EQ(outcome.messages_dispatched, 0u);
    EXPECT(outcome.die_count_before_deferred_shutdown > 0);
}

TEST_CASE(sync_request_to_a_closed_peer_that_owns_this_process_shuts_down)
{
    Core::EventLoop loop;

    auto pair = TRY_OR_FAIL(IPC::Transport::create_paired());

    CountingStub stub;
    auto connection = TestConnection::construct(stub, move(pair.local));
    connection->set_peer_owns_this_process(true);

    {
        auto hung_up_peer = move(pair.remote_handle);
    }
    // The transport has seen the peer close by the time this returns, but the connection hasn't drained it yet.
    connection->wait_for_transport_to_become_readable();

    // Whether the post itself fails is up to the transport. If it doesn't, then the wait for the response finds the
    // peer gone.
    if (!connection->post_sync_request(TestMessage { TARGET_MESSAGE_ID }, TARGET_MESSAGE_ID).is_error())
        EXPECT(!connection->call_wait_for_specific_endpoint_message_impl(TEST_MAGIC, TARGET_MESSAGE_ID));

    EXPECT(connection->die_count() > 0);
    EXPECT_EQ(stub.handle_count(), 0u);

    while (loop.pump(Core::EventLoop::WaitMode::PollForEvents) != 0)
        ;
}

// A wait that finds the transport closed still takes the response that the peer sent before it went.
TEST_CASE(sync_wait_takes_a_response_that_arrived_before_the_peer_closed)
{
    Core::EventLoop loop;

    auto pair = TRY_OR_FAIL(IPC::Transport::create_paired());

    CountingStub stub;
    auto connection = TestConnection::construct(stub, move(pair.local));

    {
        CountingStub peer_stub;
        auto peer = TestConnection::construct(peer_stub, TRY_OR_FAIL(pair.remote_handle.create_transport()));
        TRY_OR_FAIL(peer->post_message(TestMessage { OTHER_MESSAGE_ID }));
        TRY_OR_FAIL(peer->post_message(TestMessage { TARGET_MESSAGE_ID }));
        peer->transport().close_after_sending_all_pending_messages();
    }

    // Nothing drains the transport before the wait, so the response is still in it when the wait begins.
    auto deadline = MonotonicTime::now() + AK::Duration::from_seconds(10);
    while (connection->is_open() && MonotonicTime::now() < deadline)
        connection->wait_for_transport_to_become_readable(deadline);
    EXPECT(!connection->is_open());
    if (connection->is_open())
        return;

    EXPECT(connection->call_wait_for_specific_endpoint_message_impl(TEST_MAGIC, TARGET_MESSAGE_ID));
    EXPECT_EQ(stub.handle_count(), 0u);

    while (loop.pump(Core::EventLoop::WaitMode::PollForEvents) != 0)
        ;
}

// The caller of a request that failed may still use the connection, which dying could let go of.
TEST_CASE(sync_request_to_a_closed_peer_dies_from_the_event_loop)
{
    Core::EventLoop loop;

    auto pair = TRY_OR_FAIL(IPC::Transport::create_paired());

    CountingStub stub;
    auto connection = TestConnection::construct(stub, move(pair.local));

    {
        auto hung_up_peer = move(pair.remote_handle);
    }
    connection->wait_for_transport_to_become_readable();

    EXPECT(connection->post_sync_request(TestMessage { TARGET_MESSAGE_ID }, TARGET_MESSAGE_ID).is_error());
    EXPECT_EQ(connection->die_count(), 0u);
    EXPECT_EQ(connection->lost_peer_during_sync_request_count(), 0u);

    while (loop.pump(Core::EventLoop::WaitMode::PollForEvents) != 0)
        ;
    EXPECT(connection->die_count() > 0);
    EXPECT_EQ(connection->lost_peer_during_sync_request_count(), 1u);
}

static IPC::MessageBuffer message_that_is_too_big_to_send()
{
    Vector<IPC::Attachment> attachments;
    attachments.resize(IPC::MAX_MESSAGE_FD_COUNT + 1);
    return { MUST(TestMessage { TARGET_MESSAGE_ID }.encode()).take_data(), move(attachments) };
}

static void pump_until(Core::EventLoop& loop, Function<bool()> const& condition)
{
    auto deadline = MonotonicTime::now() + AK::Duration::from_seconds(10);
    while (!condition() && MonotonicTime::now() < deadline)
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    // Anything that comes after what this waited for shows up here.
    while (loop.pump(Core::EventLoop::WaitMode::PollForEvents) != 0)
        ;
}

TEST_CASE(posting_a_message_that_is_too_big_ends_the_connection_from_the_event_loop)
{
    Core::EventLoop loop;

    auto pair = TRY_OR_FAIL(IPC::Transport::create_paired());
    CountingStub stub;
    auto connection = TestConnection::construct(stub, move(pair.local));
    CountingStub peer_stub;
    auto peer = TestConnection::construct(peer_stub, TRY_OR_FAIL(pair.remote_handle.create_transport()));

    size_t reply_count = 0;
    auto request = MUST(TestMessage { OTHER_MESSAGE_ID }.encode());
    connection->send_request(request, OTHER_MESSAGE_ID, { [&](auto reply) {
        ++reply_count;
        EXPECT(reply.is_error());
    } });

    for (size_t i = 0; i < 2; ++i) {
        auto message = message_that_is_too_big_to_send();
        EXPECT(connection->post_message(message).is_error());
        EXPECT(!connection->is_open());
    }
    EXPECT_EQ(connection->die_count(), 0u);
    EXPECT_EQ(reply_count, 0u);

    pump_until(loop, [&] { return connection->die_count() > 0 && peer->die_count() > 0 && reply_count > 0; });
    EXPECT_EQ(connection->die_count(), 1u);
    EXPECT_EQ(peer->die_count(), 1u);
    EXPECT_EQ(reply_count, 1u);
}

TEST_CASE(posting_a_message_that_is_too_big_before_shutting_down_ends_the_connection_once)
{
    Core::EventLoop loop;

    auto pair = TRY_OR_FAIL(IPC::Transport::create_paired());
    CountingStub stub;
    auto connection = TestConnection::construct(stub, move(pair.local));

    auto message = message_that_is_too_big_to_send();
    EXPECT(connection->post_message(message).is_error());
    connection->shutdown();
    EXPECT_EQ(connection->die_count(), 1u);

    message = message_that_is_too_big_to_send();
    EXPECT(connection->post_message(message).is_error());

    pump_until(loop, [] { return true; });
    EXPECT_EQ(connection->die_count(), 1u);
}

TEST_CASE(sync_request_that_is_too_big_ends_the_connection)
{
    Core::EventLoop loop;

    auto pair = TRY_OR_FAIL(IPC::Transport::create_paired());
    CountingStub stub;
    auto connection = TestConnection::construct(stub, move(pair.local));

    auto request = message_that_is_too_big_to_send();
    EXPECT(connection->post_sync_request(request, TARGET_MESSAGE_ID).is_error());
    EXPECT_EQ(connection->die_count(), 0u);

    pump_until(loop, [&] { return connection->die_count() > 0; });
    EXPECT_EQ(connection->die_count(), 1u);
}

TEST_CASE(posting_a_message_that_is_too_big_from_another_thread_ends_the_connection)
{
    Core::EventLoop loop;

    auto pair = TRY_OR_FAIL(IPC::Transport::create_paired());
    CountingStub stub;
    auto connection = TestConnection::construct(stub, move(pair.local));
    auto poster = IPC::ThreadSafeMessagePoster::create(connection->transport());

    IGNORE_USE_IN_ESCAPING_LAMBDA Atomic<bool> was_posted { false };
    auto thread = Threading::Thread::construct("Sender"sv, [poster, &was_posted]() -> intptr_t {
        auto message = message_that_is_too_big_to_send();
        was_posted = poster->try_post(message);
        return 0;
    });
    thread->start();
    // The thread's message ends this wait as well.
    EXPECT(!connection->call_wait_for_specific_endpoint_message_impl(TEST_MAGIC, TARGET_MESSAGE_ID));
    TRY_OR_FAIL(thread->join());
    EXPECT(!was_posted.load());

    pump_until(loop, [&] { return connection->die_count() > 0; });
    EXPECT_EQ(connection->die_count(), 1u);
    poster->detach_from_transport();
}

TEST_CASE(a_message_with_a_field_that_is_too_long_to_encode_is_too_big_to_send)
{
    Core::EventLoop loop;

    auto pair = TRY_OR_FAIL(IPC::Transport::create_paired());
    CountingStub stub;
    auto connection = TestConnection::construct(stub, move(pair.local));

    auto message = TRY_OR_FAIL(TestMessage { TARGET_MESSAGE_ID }.encode());
    IPC::Encoder encoder { message };
    EXPECT(!message.is_too_big_to_send());
    TRY_OR_FAIL(encoder.encode_size(static_cast<size_t>(NumericLimits<u32>::max()) + 1));
    TRY_OR_FAIL(encoder.encode("The rest of the message"sv));
    EXPECT(message.is_too_big_to_send());

    size_t reply_count = 0;
    connection->send_request(message, TARGET_MESSAGE_ID, { [&](auto reply) {
        ++reply_count;
        EXPECT(reply.is_error());
    } });
    pump_until(loop, [&] { return connection->die_count() > 0 && reply_count > 0; });
    EXPECT_EQ(connection->die_count(), 1u);
    EXPECT_EQ(reply_count, 1u);
}

TEST_CASE(a_reply_that_is_too_big_to_send_lets_go_of_the_request)
{
    auto pair = TRY_OR_FAIL(IPC::Transport::create_paired());
    auto peer = TRY_OR_FAIL(pair.remote_handle.create_transport());
    auto poster = IPC::ThreadSafeMessagePoster::create(*pair.local);

    TestMessage request { TARGET_MESSAGE_ID };
    request.set_request_id(7);
    request.set_reply_poster(poster);
    IPC::Reply<> reply { request, []() -> ErrorOr<IPC::MessageBuffer> { return message_that_is_too_big_to_send(); } };
    reply();
    EXPECT(pair.local->is_open());

    peer->wait_until_readable();
    Vector<IPC::MessageHeader> headers;
    (void)peer->read_as_many_messages_as_possible_without_blocking([&](auto&& message) {
        headers.append(*IPC::MessageHeader::read(message.bytes.bytes()));
    });
    EXPECT_EQ(headers.size(), 1uz);
    EXPECT_EQ(headers[0].message_id, IPC::ABANDONED_REQUEST_MESSAGE_ID);
    EXPECT_EQ(headers[0].request_id, 7u);
    poster->detach_from_transport();
}

TEST_CASE(sync_wait_on_a_closed_peer_that_owns_this_process_shuts_down)
{
    Core::EventLoop loop;

    auto pair = TRY_OR_FAIL(IPC::Transport::create_paired());

    CountingStub stub;
    auto connection = TestConnection::construct(stub, move(pair.local));
    connection->set_peer_owns_this_process(true);

    {
        auto hung_up_peer = move(pair.remote_handle);
    }
    connection->wait_for_transport_to_become_readable();

    EXPECT(!connection->call_wait_for_specific_endpoint_message_impl(TEST_MAGIC, TARGET_MESSAGE_ID));
    EXPECT(connection->die_count() > 0);

    while (loop.pump(Core::EventLoop::WaitMode::PollForEvents) != 0)
        ;
}
