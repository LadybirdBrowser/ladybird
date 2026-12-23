/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2022, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Atomic.h>
#include <AK/AtomicRefCounted.h>
#include <AK/Forward.h>
#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/Mutex.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Queue.h>
#include <AK/ThreadID.h>
#include <AK/Time.h>
#include <LibCore/EventReceiver.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/FfiConnection.h>
#include <LibIPC/Forward.h>
#include <LibIPC/Message.h>
#include <LibIPC/RawMessage.h>
#include <LibIPC/ReceivedMessageBytes.h>
#include <LibIPC/Reply.h>
#include <LibIPC/ReplyCallback.h>
#include <LibIPC/ThreadSafeMessagePoster.h>
#include <LibIPC/Transport.h>

namespace IPC {

// Lets any thread end the sync requests of the thread this is installed on, on whichever connection they are. A request
// that may fail then fails, now and from then on, rather than wait for a peer that may never answer. This is for a thread
// that shares its process with others, so that it cannot just exit. Such a thread has no use for a request that cannot
// fail, which would take the whole process along, so it may not make one; see send_sync().
class SyncRequestCanceller final : public AtomicRefCounted<SyncRequestCanceller> {
public:
    static NonnullRefPtr<SyncRequestCanceller> create() { return adopt_ref(*new SyncRequestCanceller); }

    // This stays the canceller of the current thread until the thread ends.
    void install_on_this_thread();
    static bool is_installed_on_this_thread();

    void cancel();
    bool is_cancelled() const { return m_cancelled.load(AK::MemoryOrder::memory_order_acquire); }

    enum class WaitStart : u8 {
        NoCancellerInstalled,
        MayWait,
        AlreadyCancelled,
    };
    // For a sync request of the current thread that waits on something other than a Transport. While the wait is
    // registered, cancel() calls interrupt(context) on the cancelling thread. Only MayWait registers the wait, and
    // must be followed by end_wait_on_this_thread() once the wait is over.
    static WaitStart begin_wait_on_this_thread(void* context, void (*interrupt)(void* context));
    static void end_wait_on_this_thread();

private:
    friend class ConnectionBase;

    SyncRequestCanceller() = default;

    void set_transport_waited_on(Transport*);

    Atomic<bool> m_cancelled { false };
    Mutex m_mutex;
    Transport* m_transport_waited_on { nullptr };
    void* m_wait_interrupt_context { nullptr };
    void (*m_interrupt_wait)(void* context) { nullptr };
};

class ConnectionBase : public Core::EventReceiver {
    C_OBJECT_ABSTRACT(ConnectionBase);

public:
    virtual ~ConnectionBase() override;

    [[nodiscard]] bool is_open() const;
    ErrorOr<void> post_message(Message const&);
    ErrorOr<void> post_message(MessageBuffer&);

    // Sends a request that the peer answers when it can. The callback runs once, in order with the messages that arrive,
    // or from the event loop once it is clear that no reply comes. It never runs before this returns, nor inside die().
    void send_request(MessageBuffer&, i32 response_message_id, ReplyCallback<NonnullOwnPtr<Message>>);

    void shutdown();
    virtual void die() { }

    // Tells the connection that its peer owns this process — i.e. that the process exists only to serve that peer, and
    // that die() ends it, right away or once its event loop unwinds. Such a process has nothing left to do once that
    // peer has closed the connection. So, the connection then shuts down rather than be used any further: It drops
    // whatever the peer sent before closing, rather than dispatch that to handlers that'd find the connection closed
    // under them. And it shuts down on a sync request, rather than fail one whose caller may have no way to carry on
    // without the response.
    // Gecko/WebKit/Blink do the same for a child process's connection to its parent, each exiting the process right
    // there: Gecko SetAbortOnError, Blink TerminateSelfOnDisconnect, WebKit
    // setDidCloseOnConnectionWorkQueueCallback/setShouldExitOnSyncMessageSendFailure.
    // NB: Those all exit from their IO thread, which also ends a process whose main thread is stuck in script. This
    // acts on the connection's own thread only — so it doesn't.
    void set_peer_owns_this_process(bool value) { m_peer_owns_this_process = value; }

    Transport& transport() const { return *m_transport; }

    // Messages of one kind that have arrived and have not been dispatched yet, in
    // arrival order. A caller that asked the peer for state synchronously reads what the peer sent ahead of
    // its answer this way, without dispatching anything else out of turn.
    Vector<NonnullOwnPtr<Message>> take_unprocessed_messages(u32 endpoint_magic, i32 message_id);

    // A sync request cannot get a response, as a peer that owns this process has closed the connection. The caller of
    // send_sync() has no way to carry on, so a connection whose die() returns has to end the process here.
    virtual void did_lose_peer_during_sync_request() { shutdown(); }

    // Dispatch every message the peer has already sent on this connection, without waiting for new ones.
    void dispatch_pending_messages();

    FfiConnection to_ffi_with_one_reference();

    template<typename RequestType, typename... Args>
    NonnullOwnPtr<typename RequestType::ResponseType> send_sync(Args&&... args)
    {
        // NB: A peer that dies here ends this process, and nothing can stop this wait. A thread with a canceller has to
        //     fail on its own, so all it asks for goes through send_sync_but_allow_failure().
        VERIFY(!SyncRequestCanceller::is_installed_on_this_thread());
        auto request_id = MUST(post_sync_request(RequestType(forward<Args>(args)...), RequestType::ResponseType::static_message_id()));
        auto response = wait_for_response<typename RequestType::ResponseType>(request_id, MayCancel::No);
        VERIFY(response);
        return response.release_nonnull();
    }

    template<typename RequestType, typename... Args>
    OwnPtr<typename RequestType::ResponseType> send_sync_but_allow_failure(Args&&... args)
    {
        auto request_id = post_sync_request(RequestType(forward<Args>(args)...), RequestType::ResponseType::static_message_id());
        if (request_id.is_error())
            return nullptr;
        return wait_for_response<typename RequestType::ResponseType>(request_id.value(), MayCancel::Yes);
    }

    // None if the deadline passes first, or the peer goes away. A response that comes after the deadline is dropped.
    template<typename RequestType, typename... Args>
    OwnPtr<typename RequestType::ResponseType> send_sync_until(MonotonicTime deadline, Args&&... args)
    {
        auto request_id = post_sync_request(RequestType(forward<Args>(args)...), RequestType::ResponseType::static_message_id());
        if (request_id.is_error())
            return nullptr;
        return wait_for_response<typename RequestType::ResponseType>(request_id.value(), MayCancel::Yes, deadline);
    }

    // Waits for a message from the peer and handles none of the others meanwhile, which stay queued in order. None if
    // the deadline passes first, or the peer goes away.
    template<typename MessageType>
    OwnPtr<MessageType> wait_for_specific_endpoint_message_until(MonotonicTime deadline)
    {
        if (auto message = wait_for_specific_endpoint_message_impl(MessageType::ENDPOINT_MAGIC, MessageType::static_message_id(), MayCancel::No, deadline))
            return message.template release_nonnull<MessageType>();
        return {};
    }

protected:
    enum class MayCancel {
        No,
        Yes,
    };

    template<typename MessageType>
    OwnPtr<MessageType> wait_for_specific_endpoint_message(MayCancel may_cancel = MayCancel::No)
    {
        if (auto message = wait_for_specific_endpoint_message_impl(MessageType::ENDPOINT_MAGIC, MessageType::static_message_id(), may_cancel))
            return message.template release_nonnull<MessageType>();
        return {};
    }

    template<typename ResponseType>
    OwnPtr<ResponseType> wait_for_response(u64 request_id, MayCancel may_cancel, Optional<MonotonicTime> deadline = {})
    {
        if (auto message = wait_for_response_impl(ResponseType::ENDPOINT_MAGIC, request_id, may_cancel, deadline))
            return message.template release_nonnull<ResponseType>();
        return {};
    }

    explicit ConnectionBase(IPC::Stub&, NonnullOwnPtr<Transport>, u32 local_endpoint_magic);

    virtual void shutdown_with_error(Error const&);
    virtual OwnPtr<Message> try_parse_message(ReceivedMessageBytes const&, Queue<Attachment>&) = 0;
    // Called as a message that arrives raw is parsed, before the connection gets to handle it.
    virtual void did_parse_raw_message(RawMessage&) { }

    // Has the connection ask, before it handles each message, whether that message can be handled yet. When the check
    // says no, the connection handles nothing more, that message or what arrived after it, until
    // resume_handling_messages(). What arrives meanwhile queues behind, in order. Both run on the owner thread.
    void set_message_readiness_check(Function<bool(Message const&)>);
    void resume_handling_messages();

    // Answers with the request ID that the response will carry.
    ErrorOr<u64> post_sync_request(Message const&, i32 response_message_id);
    ErrorOr<u64> post_sync_request(MessageBuffer&, i32 response_message_id);
    // None as well if the peer let go of the request without answering it.
    OwnPtr<IPC::Message> wait_for_response_impl(u32 endpoint_magic, u64 request_id, MayCancel = MayCancel::No, Optional<MonotonicTime> deadline = {});
    OwnPtr<IPC::Message> wait_for_specific_endpoint_message_impl(u32 endpoint_magic, int message_id, MayCancel = MayCancel::No, Optional<MonotonicTime> deadline = {});
    OwnPtr<IPC::Message> wait_for_matching_message(Function<bool(Message const&)> const& matches, MayCancel, Optional<MonotonicTime> deadline);
    void wait_for_transport_to_become_readable(Optional<MonotonicTime> deadline = {});
    enum class PeerEOF {
        No,
        Yes
    };
    PeerEOF drain_messages_from_peer();
    void did_find_transport_closed_during_sync_request();

    void handle_messages();

    bool send_raw_sync_request(MessageBuffer&, u32 response_endpoint_magic, i32 response_message_id, Function<void(FfiRawMessage)> const& hand_over_response);
    static bool send_sync_request_from_rust(void* connection, ReadonlyBytes, ReadonlySpan<RawAttachment>, u32 response_endpoint_magic, i32 response_message_id, void* response_sink, void (*take_response)(void* response_sink, FfiRawMessage));
    static void ref_from_rust(void* connection);
    static void unref_from_rust(void* connection);

    AK::ThreadID m_owner_thread_id { AK::ThreadID::current() };

    IPC::Stub& m_local_stub;

    NonnullOwnPtr<Transport> m_transport;

    Vector<OwnPtr<Message>> m_unprocessed_messages;
    Vector<Span<OwnPtr<Message>>> m_dispatching_message_batches;
    Function<bool(Message const&)> m_is_message_ready;

    struct UnansweredRequest {
        u32 endpoint_magic { 0 };
        i32 response_message_id { 0 };
        // A synchronous request has none, and neither has one that was cancelled. A request stays here after its wait
        // gave up or it was cancelled, so that a late response is expected.
        Function<void(ReplyOr<NonnullOwnPtr<Message>>)> on_reply {};
        RefPtr<Core::Timer> time_limit {};
    };
    void handle_response(NonnullOwnPtr<Message>);
    // Tells the peer that nothing waits for the reply any longer, and gives up the callback without calling it.
    Function<void(ReplyOr<NonnullOwnPtr<Message>>)> cancel_request(u64 request_id);
    void time_out_request(u64 request_id);
    void fail_unanswered_requests();
    void handle_cancellation(u64 request_id);
    void cancel_unanswered_requests_of_peer();
    ThreadSafeMessagePoster& reply_poster();

    OrderedHashMap<u64, UnansweredRequest> m_unanswered_requests;
    u64 m_last_request_id { 0 };
    RefPtr<ThreadSafeMessagePoster> m_reply_poster;

    u32 m_local_endpoint_magic { 0 };
    bool m_dispatch_paused { false };
    bool m_dispatch_deferred { false };

    bool m_peer_owns_this_process { false };
    bool m_is_waiting_for_sync_response { false };
    bool m_died { false };
};

template<typename LocalEndpoint, typename PeerEndpoint>
class Connection : public ConnectionBase {
public:
    using LocalEndpointType = LocalEndpoint;
    using PeerEndpointType = PeerEndpoint;

    Connection(IPC::Stub& local_stub, NonnullOwnPtr<Transport> transport)
        : ConnectionBase(local_stub, move(transport), LocalEndpoint::static_magic())
    {
    }

protected:
    virtual OwnPtr<Message> try_parse_message(ReceivedMessageBytes const& received_bytes, Queue<Attachment>& attachments) override
    {
        auto bytes = received_bytes.bytes();
        auto header = MessageHeader::read(bytes);
        if (!header.has_value()) {
            dbgln("Failed to parse IPC message: It has no header");
            return nullptr;
        }

        if (header->endpoint_magic == PeerEndpoint::static_magic() && header->message_id == ABANDONED_REQUEST_MESSAGE_ID)
            return make<RawMessage>(*header, "AbandonedRequest"sv, received_bytes, Vector<Attachment> {});
        if (header->endpoint_magic == LocalEndpoint::static_magic() && header->message_id == CANCELLED_REQUEST_MESSAGE_ID)
            return make<RawMessage>(*header, "CancelledRequest"sv, received_bytes, Vector<Attachment> {});

        Optional<StringView> message_name;
        if (header->endpoint_magic == LocalEndpoint::static_magic())
            message_name = LocalEndpoint::name_of_request_that_arrives_raw(header->message_id);
        else if (header->endpoint_magic == PeerEndpoint::static_magic())
            message_name = PeerEndpoint::name_of_response_that_arrives_raw(header->message_id);
        if (message_name.has_value()) {
            Vector<Attachment> attachments_of_message;
            while (!attachments.is_empty())
                attachments_of_message.append(attachments.dequeue());
            auto message = make<RawMessage>(*header, *message_name, received_bytes, move(attachments_of_message));
            did_parse_raw_message(*message);
            return message;
        }

        auto local_message = LocalEndpoint::decode_message(bytes, attachments);
        if (!local_message.is_error()) {
            local_message.value()->set_request_id(header->request_id);
            return local_message.release_value();
        }

        auto peer_message = PeerEndpoint::decode_message(bytes, attachments);
        if (!peer_message.is_error()) {
            peer_message.value()->set_request_id(header->request_id);
            return peer_message.release_value();
        }

        dbgln("Failed to parse IPC message:");
        dbgln("  Local endpoint error: {}", local_message.error());
        dbgln("  Peer endpoint error: {}", peer_message.error());

        return nullptr;
    }
};

}
