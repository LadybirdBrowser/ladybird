/*
 * Copyright (c) 2021-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2022, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Diagnostics.h>
#include <AK/ScopeGuard.h>
#include <AK/TemporaryChange.h>
#include <AK/Vector.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibIPC/Connection.h>
#include <LibIPC/Encoder.h>
#include <LibIPC/Message.h>
#include <LibIPC/Stub.h>

namespace IPC {

// NB: Drop each thread's reference when that thread exits.
#ifdef AK_COMPILER_CLANG
AK_IGNORE_DIAGNOSTIC("-Wexit-time-destructors", static thread_local RefPtr<SyncRequestCanceller> s_sync_request_canceller)
#else
static thread_local RefPtr<SyncRequestCanceller> s_sync_request_canceller;
#endif

void SyncRequestCanceller::install_on_this_thread()
{
    s_sync_request_canceller = *this;
}

bool SyncRequestCanceller::is_installed_on_this_thread()
{
    return s_sync_request_canceller;
}

void SyncRequestCanceller::cancel()
{
    m_cancelled.store(true, AK::MemoryOrder::memory_order_release);

    MutexLocker locker(m_mutex);
    if (m_transport_waited_on)
        m_transport_waited_on->interrupt_wait_until_readable();
    if (m_interrupt_wait)
        m_interrupt_wait(m_wait_interrupt_context);
}

SyncRequestCanceller::WaitStart SyncRequestCanceller::begin_wait_on_this_thread(void* context, void (*interrupt)(void* context))
{
    VERIFY(interrupt);
    auto canceller = s_sync_request_canceller;
    if (!canceller)
        return WaitStart::NoCancellerInstalled;

    // The canceller knows the wait before this thread looks at its flag, so it cannot slip in between that look and
    // the wait: if it does not find the wait, this thread sees the flag.
    {
        MutexLocker locker(canceller->m_mutex);
        VERIFY(!canceller->m_interrupt_wait);
        canceller->m_wait_interrupt_context = context;
        canceller->m_interrupt_wait = interrupt;
    }
    if (canceller->is_cancelled()) {
        end_wait_on_this_thread();
        return WaitStart::AlreadyCancelled;
    }
    return WaitStart::MayWait;
}

void SyncRequestCanceller::end_wait_on_this_thread()
{
    auto canceller = s_sync_request_canceller;
    VERIFY(canceller);
    MutexLocker locker(canceller->m_mutex);
    canceller->m_wait_interrupt_context = nullptr;
    canceller->m_interrupt_wait = nullptr;
}

void SyncRequestCanceller::set_transport_waited_on(Transport* transport)
{
    MutexLocker locker(m_mutex);
    m_transport_waited_on = transport;
}

ConnectionBase::ConnectionBase(IPC::Stub& local_stub, NonnullOwnPtr<Transport> transport, u32 local_endpoint_magic)
    : m_local_stub(local_stub)
    , m_transport(move(transport))
    , m_local_endpoint_magic(local_endpoint_magic)
{
    m_transport->set_up_read_hook([this] {
        NonnullRefPtr protect = *this;
        drain_messages_from_peer();
        handle_messages();
    });
}

ConnectionBase::~ConnectionBase()
{
    fail_unanswered_requests();
    cancel_unanswered_requests_of_peer();
    if (m_reply_poster)
        m_reply_poster->detach_from_transport();
}

bool ConnectionBase::is_open() const
{
    return m_transport->is_open();
}

ErrorOr<void> ConnectionBase::post_message(Message const& message)
{
    auto buffer = TRY(message.encode());
    return post_message(buffer);
}

ErrorOr<void> ConnectionBase::post_message(MessageBuffer& buffer)
{
    // NOTE: If this connection is being shut down, but has not yet been destroyed,
    //       the socket will be closed. Don't try to send more messages.
    if (!m_transport->is_open())
        return Error::from_string_literal("Trying to post_message during IPC shutdown");

    TRY(buffer.transfer_message(*m_transport));

    return {};
}

void ConnectionBase::send_request(MessageBuffer& request, i32 response_message_id, ReplyCallback<NonnullOwnPtr<Message>> on_reply)
{
    VERIFY(m_owner_thread_id.is_current_thread());
    auto request_id = ++m_last_request_id;
    request.set_request_id(request_id);
    auto endpoint_magic = request.header()->endpoint_magic;
    if (auto result = post_message(request); result.is_error()) {
        Core::deferred_invoke([on_reply = move(on_reply)] { on_reply.deliver(ReplyError::PeerDisconnected); });
        return;
    }

    auto cancellable_request = on_reply.terms().cancellable_request;
    RefPtr<Core::Timer> time_limit;
    if (on_reply.terms().time_limit.has_value()) {
        time_limit = Core::Timer::create_single_shot(*on_reply.terms().time_limit, [this, request_id] { time_out_request(request_id); });
        time_limit->start();
    }
    m_unanswered_requests.set(request_id, { endpoint_magic, response_message_id, on_reply.release_callback(), move(time_limit) });
    if (cancellable_request) {
        cancellable_request->did_send([weak_this = make_weak_ptr<ConnectionBase>(), request_id] {
            if (weak_this)
                (void)weak_this->cancel_request(request_id);
        });
    }
}

Function<void(ReplyOr<NonnullOwnPtr<Message>>)> ConnectionBase::cancel_request(u64 request_id)
{
    VERIFY(m_owner_thread_id.is_current_thread());
    auto request = m_unanswered_requests.find(request_id);
    if (request == m_unanswered_requests.end())
        return {};

    MessageBuffer cancellation;
    Encoder encoder { cancellation };
    MUST(encoder.encode(MessageHeader { request->value.endpoint_magic, CANCELLED_REQUEST_MESSAGE_ID, request_id }));
    (void)post_message(cancellation);
    // NB: The request stays here, as the peer still answers it or lets go of it.
    if (auto time_limit = request->value.time_limit)
        time_limit->stop();
    return move(request->value.on_reply);
}

void ConnectionBase::time_out_request(u64 request_id)
{
    // NB: The callback can end the connection, and with it the timer that calls this.
    Core::deferred_invoke([on_reply = cancel_request(request_id)] { on_reply(ReplyError::TimedOut); });
}

void ConnectionBase::handle_response(NonnullOwnPtr<Message> response)
{
    auto request = m_unanswered_requests.find(response->request_id());
    auto is_abandoned = response->message_id() == ABANDONED_REQUEST_MESSAGE_ID;
    if (request == m_unanswered_requests.end() || (!is_abandoned && response->message_id() != request->value.response_message_id)) {
        dbgln("IPC::ConnectionBase ({:p}) got a {} that answers no request, disconnecting.", this, response->message_name());
        shutdown();
        return;
    }
    auto on_reply = move(request->value.on_reply);
    m_unanswered_requests.remove(request);
    if (!on_reply)
        return;
    if (is_abandoned)
        on_reply(ReplyError::Abandoned);
    else
        on_reply(move(response));
}

void ConnectionBase::fail_unanswered_requests()
{
    auto requests = move(m_unanswered_requests);
    requests.remove_all_matching([](auto const&, auto const& request) { return !request.on_reply; });
    if (requests.is_empty() || !Core::EventLoop::is_running())
        return;
    Core::deferred_invoke([requests = move(requests)] {
        for (auto const& [_, request] : requests)
            request.on_reply(ReplyError::PeerDisconnected);
    });
}

void ConnectionBase::handle_cancellation(u64 request_id)
{
    if (!m_reply_poster)
        return;
    if (auto on_cancelled = m_reply_poster->take_cancellation_callback(request_id))
        on_cancelled();
}

void ConnectionBase::cancel_unanswered_requests_of_peer()
{
    if (m_reply_poster && Core::EventLoop::is_running())
        Core::deferred_invoke([poster = NonnullRefPtr { *m_reply_poster }] { poster->run_cancellation_callbacks(); });
}

ThreadSafeMessagePoster& ConnectionBase::reply_poster()
{
    if (!m_reply_poster)
        m_reply_poster = ThreadSafeMessagePoster::create(*m_transport);
    return *m_reply_poster;
}

ErrorOr<u64> ConnectionBase::post_sync_request(Message const& request, i32 response_message_id)
{
    auto buffer = TRY(request.encode());
    return post_sync_request(buffer, response_message_id);
}

ErrorOr<u64> ConnectionBase::post_sync_request(MessageBuffer& request, i32 response_message_id)
{
    auto request_id = ++m_last_request_id;
    request.set_request_id(request_id);
    auto result = post_message(request);
    // NB: No response can come if the peer has closed the connection, which is the peer going away just as when a wait
    // for the response finds it gone. So, the connection learns of that, rather than hand the failure to a caller that
    // may have no way to carry on.
    if (result.is_error() && !is_open())
        did_find_transport_closed_during_sync_request();
    TRY(move(result));
    m_unanswered_requests.set(request_id, { .response_message_id = response_message_id });
    return request_id;
}

void ConnectionBase::did_find_transport_closed_during_sync_request()
{
    if (m_peer_owns_this_process) {
        did_lose_peer_during_sync_request();
        return;
    }
    // NB: The caller of the request that failed may still use the connection, which dying could let go of. The event
    // loop keeps it alive until then.
    if (!m_died)
        deferred_invoke([this] { did_lose_peer_during_sync_request(); });
}

bool ConnectionBase::send_raw_sync_request(MessageBuffer& request, u32 response_endpoint_magic, i32 response_message_id, Function<void(FfiRawMessage)> const& hand_over_response)
{
    auto request_id = post_sync_request(request, response_message_id);
    if (request_id.is_error())
        return false;
    auto response = wait_for_response_impl(response_endpoint_magic, request_id.value(), MayCancel::Yes);
    if (!response)
        return false;
    return hand_response_to_rust(*response, hand_over_response);
}

void ConnectionBase::send_raw_request(MessageBuffer& request, i32 response_message_id, ReplyCallback<FfiRawMessage> on_reply)
{
    auto terms = on_reply.terms();
    auto hand_over_reply = [this, on_reply = move(on_reply)](ReplyOr<NonnullOwnPtr<Message>> response) {
        if (response.is_error()) {
            on_reply.deliver(response.release_error());
            return;
        }
        // NB: The callback can let go of the connection.
        NonnullRefPtr protector { *this };
        (void)hand_response_to_rust(*response.value(), [&](FfiRawMessage message) { on_reply.deliver(message); });
    };
    send_request(request, response_message_id, { move(hand_over_reply), move(terms) });
}

// Answers whether Rust could use the response. If not, the connection ends.
bool ConnectionBase::hand_response_to_rust(Message& response, Function<void(FfiRawMessage)> const& hand_over_response)
{
    auto outcome = static_cast<RawMessage&>(response).hand_to_rust(hand_over_response);
    if (!outcome.misbehavior.has_value())
        return true;
    dbgln("IPC::ConnectionBase ({:p}) got a response it cannot use ({}), disconnecting.", this, *outcome.misbehavior);
    shutdown();
    return false;
}

void ConnectionBase::post_message_from_rust(void* connection, ReadonlyBytes bytes, ReadonlySpan<RawAttachment> attachments)
{
    auto& self = *static_cast<ConnectionBase*>(connection);
    VERIFY(self.m_owner_thread_id.is_current_thread());
    auto message = adopt_encoded_message(bytes, attachments);
    // NB: A message is lost once the peer is gone, as any other.
    (void)self.post_message(message);
}

bool ConnectionBase::send_sync_request_from_rust(void* connection, ReadonlyBytes bytes, ReadonlySpan<RawAttachment> attachments, u32 response_endpoint_magic, i32 response_message_id, void* response_sink, void (*take_response)(void* response_sink, FfiRawMessage))
{
    auto& self = *static_cast<ConnectionBase*>(connection);
    VERIFY(self.m_owner_thread_id.is_current_thread());
    auto request = adopt_encoded_message(bytes, attachments);
    return self.send_raw_sync_request(request, response_endpoint_magic, response_message_id, [&](FfiRawMessage response) {
        take_response(response_sink, response);
    });
}

void ConnectionBase::ref_from_rust(void* connection)
{
    auto& self = *static_cast<ConnectionBase*>(connection);
    VERIFY(self.m_owner_thread_id.is_current_thread());
    self.ref();
}

void ConnectionBase::unref_from_rust(void* connection)
{
    auto& self = *static_cast<ConnectionBase*>(connection);
    VERIFY(self.m_owner_thread_id.is_current_thread());
    self.unref();
}

FfiConnection ConnectionBase::to_ffi_with_one_reference()
{
    VERIFY(m_owner_thread_id.is_current_thread());
    ref();
    return {
        .connection_with_one_reference = this,
        .post_message = post_message_from_rust,
        .send_sync_request = send_sync_request_from_rust,
        .ref = ref_from_rust,
        .unref = unref_from_rust,
    };
}

void ConnectionBase::shutdown()
{
    VERIFY(m_owner_thread_id.is_current_thread());
    if (m_died)
        return;
    m_died = true;
    m_transport->close();

    m_unprocessed_messages.clear();
    for (auto batch : m_dispatching_message_batches) {
        for (auto& message : batch)
            message.clear();
    }
    fail_unanswered_requests();
    cancel_unanswered_requests_of_peer();

    die();
}

void ConnectionBase::shutdown_with_error(Error const& error)
{
    dbgln("IPC::ConnectionBase ({:p}) had an error ({}), disconnecting.", this, error);
    shutdown();
}

Vector<NonnullOwnPtr<Message>> ConnectionBase::take_unprocessed_messages(u32 endpoint_magic, i32 message_id)
{
    VERIFY(m_owner_thread_id.is_current_thread());
    Vector<NonnullOwnPtr<Message>> taken;
    // A handler can make a synchronous request while older messages still await dispatch
    // in its batch. Take those first, including batches suspended by nested event loops.
    for (auto batch : m_dispatching_message_batches) {
        for (auto& message : batch) {
            if (message && message->endpoint_magic() == endpoint_magic && message->message_id() == message_id)
                taken.append(message.release_nonnull());
        }
    }
    m_unprocessed_messages.remove_all_matching([&](auto& message) {
        if (message->endpoint_magic() != endpoint_magic || message->message_id() != message_id)
            return false;
        taken.append(message.release_nonnull());
        return true;
    });
    return taken;
}

void ConnectionBase::dispatch_pending_messages()
{
    VERIFY(m_owner_thread_id.is_current_thread());
    m_transport->wait_until_incoming_is_current();
    drain_messages_from_peer();
    handle_messages();
}

void ConnectionBase::handle_messages()
{
    VERIFY(m_owner_thread_id.is_current_thread());
    if (m_died)
        return;
    auto messages = move(m_unprocessed_messages);
    m_dispatching_message_batches.append(messages.span());
    ScopeGuard remove_batch = [&] { m_dispatching_message_batches.take_last(); };
    for (auto& message : messages) {
        if (!message)
            continue;
        if (message->endpoint_magic() != m_local_endpoint_magic && message->request_id() == 0) {
            message.clear();
            continue;
        }

        bool connection_is_open = is_open();
        if (!connection_is_open && m_peer_owns_this_process) {
            // NB: A peer that owns this process has closed the connection, so there's nothing left to do here but shut
            // down; see set_peer_owns_this_process().
            shutdown();
            return;
        }

        if (message->message_id() == CANCELLED_REQUEST_MESSAGE_ID) {
            auto request_id = message->request_id();
            message.clear();
            handle_cancellation(request_id);
            continue;
        }

        if (!connection_is_open)
            dbgln("Handling message while connection closed: {}", message->message_name());
        if (message->endpoint_magic() != m_local_endpoint_magic) {
            handle_response(message.release_nonnull());
            continue;
        }

        auto request_id = message->request_id();
        if (request_id != 0)
            message->set_reply_poster(reply_poster());
        auto handler_result = m_local_stub.handle(message.release_nonnull());
        if (handler_result.is_error()) {
            dbgln("IPC::ConnectionBase::handle_messages: {}", handler_result.error());
            continue;
        }

        if (!is_open())
            continue;

        if (auto response = handler_result.release_value()) {
            response->abandon_request_if_too_big_to_send();
            response->set_request_id(request_id);
            if (auto post_result = post_message(*response); post_result.is_error())
                dbgln("IPC::ConnectionBase::handle_messages: {}", post_result.error());
        }
    }
}

void ConnectionBase::wait_for_transport_to_become_readable(Optional<MonotonicTime> deadline)
{
    m_transport->wait_until_readable(deadline);
}

ConnectionBase::PeerEOF ConnectionBase::drain_messages_from_peer(WaitsForResponse waits_for_response)
{
    VERIFY(m_owner_thread_id.is_current_thread());
    if (m_died)
        return PeerEOF::Yes;
    bool parse_error = false;
    auto schedule_shutdown = m_transport->read_as_many_messages_as_possible_without_blocking([&](auto&& raw_message) {
        auto bytes = raw_message.bytes.bytes();
        if (auto message = try_parse_message(raw_message.bytes, raw_message.attachments)) {
            m_unprocessed_messages.append(message.release_nonnull());
        } else {
            dbgln("Failed to parse IPC message {:hex-dump}", bytes);
            parse_error = true;
        }
    });

    if (parse_error) {
        dbgln("IPC::ConnectionBase ({:p}): Disconnecting peer after failing to parse a message", this);
        schedule_shutdown = Transport::ShouldShutdown::Yes;
    }

    // NB: Once a peer that owns this process has closed the connection, whatever it sent before closing is moot — and
    // dispatching that would run handlers on a connection that's closed under them. So, drop it all and shut down now,
    // rather than after one last dispatch; see set_peer_owns_this_process().
    if (schedule_shutdown == Transport::ShouldShutdown::Yes && m_peer_owns_this_process) {
        // NB: A wait for a sync response acts on this once it sees that no response came, and shuts down then.
        if (m_is_waiting_for_sync_response)
            m_unprocessed_messages.clear();
        else
            shutdown();
        return PeerEOF::Yes;
    }

    // NB: A wait for a response schedules this itself, for what is left once it took the response.
    if (!m_unprocessed_messages.is_empty() && (waits_for_response == WaitsForResponse::No || schedule_shutdown == Transport::ShouldShutdown::Yes)) {
        deferred_invoke([this] {
            handle_messages();
        });
    }

    if (schedule_shutdown == Transport::ShouldShutdown::Yes) {
        deferred_invoke([this] {
            shutdown();
        });
        return PeerEOF::Yes;
    }

    return PeerEOF::No;
}

OwnPtr<IPC::Message> ConnectionBase::wait_for_response_impl(u32 endpoint_magic, u64 request_id, MayCancel may_cancel, Optional<MonotonicTime> deadline)
{
    auto response = wait_for_matching_message([&](auto const& message) { return message.endpoint_magic() == endpoint_magic && message.request_id() == request_id; }, may_cancel, deadline);
    if (!response)
        return {};
    auto request = m_unanswered_requests.take(request_id);
    if (response->message_id() == ABANDONED_REQUEST_MESSAGE_ID)
        return {};
    // NB: The peer can be gone by now, and the request with it.
    if (request.has_value() && response->message_id() != request->response_message_id) {
        dbgln("IPC::ConnectionBase ({:p}) got a {} for another request, disconnecting.", this, response->message_name());
        shutdown();
        return {};
    }
    return response;
}

OwnPtr<IPC::Message> ConnectionBase::wait_for_specific_endpoint_message_impl(u32 endpoint_magic, int message_id, MayCancel may_cancel, Optional<MonotonicTime> deadline)
{
    return wait_for_matching_message([&](auto const& message) { return message.endpoint_magic() == endpoint_magic && message.message_id() == message_id; }, may_cancel, deadline);
}

OwnPtr<IPC::Message> ConnectionBase::wait_for_matching_message(Function<bool(Message const&)> const& matches, MayCancel may_cancel, Optional<MonotonicTime> deadline)
{
    VERIFY(m_owner_thread_id.is_current_thread());
    TemporaryChange waiting_for_sync_response { m_is_waiting_for_sync_response, true };
    bool peer_disconnected_during_wait = false;

    // NB: The canceller knows the transport before this thread looks at its flag, so it cannot slip in between that look
    //     and the wait: if it does not find the transport, this thread sees the flag.
    auto canceller = may_cancel == MayCancel::Yes ? s_sync_request_canceller : nullptr;
    if (canceller)
        canceller->set_transport_waited_on(m_transport.ptr());
    ScopeGuard forget_transport = [&] {
        if (canceller)
            canceller->set_transport_waited_on(nullptr);
    };
    ScopeGuard handle_other_messages_later = [&] {
        if (!m_unprocessed_messages.is_empty()) {
            deferred_invoke([this] {
                handle_messages();
            });
        }
    };

    auto take_matching_message = [&]() -> OwnPtr<IPC::Message> {
        // A handler can wait while older messages still await dispatch in its batch, which they're taken out of here.
        for (auto batch : m_dispatching_message_batches) {
            for (auto& message : batch) {
                if (message && matches(*message))
                    return message.release_nonnull();
            }
        }
        for (size_t i = 0; i < m_unprocessed_messages.size(); ++i) {
            if (matches(*m_unprocessed_messages[i]))
                return m_unprocessed_messages.take(i);
        }
        return {};
    };

    for (;;) {
        // NB: A response that a cancelled wait leaves behind is not dispatched, as it is not for this endpoint.
        if (canceller && canceller->is_cancelled())
            return {};

        // Double check we don't already have the event waiting for us.
        // Otherwise we might end up blocked for a while for no reason.
        if (auto message = take_matching_message())
            return message;

        // NB: A transport no longer counts as open once its peer is gone or a send has failed, which can be before it has
        //     taken in everything the peer sent, the response among it.
        if (!is_open()) {
            m_transport->wait_until_incoming_is_current();
            if (drain_messages_from_peer(WaitsForResponse::Yes) == PeerEOF::Yes)
                peer_disconnected_during_wait = true;
            if (canceller && canceller->is_cancelled())
                return {};
            if (auto message = take_matching_message())
                return message;
            break;
        }
        if (deadline.has_value() && MonotonicTime::now() >= *deadline)
            return {};

        wait_for_transport_to_become_readable(deadline);
        if (drain_messages_from_peer(WaitsForResponse::Yes) == PeerEOF::Yes) {
            peer_disconnected_during_wait = true;
            break;
        }
    }

    // The EOF-reporting drain can deliver the awaited response in the same batch. A peer replying then exiting produces
    // that. Take the response instead of failing; the drain-scheduled deferred handle_messages/shutdown still run after-
    // wards. So, other messages from that final batch are dispatched in order before the connection close is acted on.
    if (peer_disconnected_during_wait) {
        if (auto message = take_matching_message())
            return message;
    }

    dbgln("Failed to receive a message that this thread waited for");

    if (!m_unprocessed_messages.is_empty()) {
        dbgln("Transport shutdown with unprocessed messages left: {}", m_unprocessed_messages.size());
        for (size_t i = 0; i < m_unprocessed_messages.size(); ++i) {
            auto& message = m_unprocessed_messages[i];
            dbgln(" Message {:03} is: {:2}-{}", i, message->message_id(), message->message_name());
        }
    }

    if (peer_disconnected_during_wait) {
        // shutdown() discards any remaining queued messages. wait_for_specific_endpoint_message_impl can be entered
        // from any sync IPC call — including from inside a constructor whose members are still being initialized. (See
        // issue #9582. PageHost's constructor issues a sync IPC before ConnectionFromClient::m_page_host has been
        // assigned.) Re-entering arbitrary handlers from here can hit uninitialized state and crash. shutdown() closes
        // the transport and calls die(). That exits processes cleanly — the same as queued close_server message would.
        did_lose_peer_during_sync_request();
    } else if (!is_open()) {
        // NB: The peer may also have been found gone before the wait began — e.g. by the transport's IO thread, right
        // after the request was posted; see set_peer_owns_this_process(). A transport whose send failed is closed as
        // well, even while the peer keeps writing, and no response can come then either.
        did_find_transport_closed_during_sync_request();
    }

    return {};
}

}

// Called by Rust/src/cancellable_wait.rs.
extern "C" IPC::SyncRequestCanceller::WaitStart ladybird_ipc_begin_cancellable_wait(void* context, void (*cancel)(void* context));
extern "C" void ladybird_ipc_end_cancellable_wait();

IPC::SyncRequestCanceller::WaitStart ladybird_ipc_begin_cancellable_wait(void* context, void (*cancel)(void* context))
{
    return IPC::SyncRequestCanceller::begin_wait_on_this_thread(context, cancel);
}

void ladybird_ipc_end_cancellable_wait()
{
    IPC::SyncRequestCanceller::end_wait_on_this_thread();
}
