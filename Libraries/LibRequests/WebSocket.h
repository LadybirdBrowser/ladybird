/*
 * Copyright (c) 2021, Dex♪ <dexes.ttp@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/Queue.h>
#include <AK/RefCounted.h>
#include <AK/Time.h>
#include <AK/Utf16String.h>
#include <AK/WeakPtr.h>
#include <LibCore/Timer.h>

namespace Requests {

class RequestClient;

class WebSocket : public RefCounted<WebSocket> {
public:
    struct Message {
        ByteBuffer data;
        bool is_text { false };
    };

    enum class Error {
        CouldNotEstablishConnection,
        ConnectionUpgradeFailed,
        ServerClosedSocket,
    };

    enum class ReadyState {
        Connecting = 0,
        Open = 1,
        Closing = 2,
        Closed = 3,
    };

    static NonnullRefPtr<WebSocket> create_from_id(Badge<RequestClient>, RequestClient& client, u64 websocket_id, Optional<Utf16String> frame_site)
    {
        return adopt_ref(*new WebSocket(client, websocket_id, move(frame_site)));
    }

    u64 id() const { return m_websocket_id; }

    ReadyState ready_state();
    void set_ready_state(ReadyState);

    ByteString subprotocol_in_use();
    void set_subprotocol_in_use(ByteString);

    void send(ReadonlyBytes binary_or_text_message, bool is_text);
    void send(StringView text_message);
    void close(u16 code = 1005, ByteString reason = {});

    Function<void()> on_open;
    Function<void(Message)> on_message;
    Function<void(u64 message_byte_count)> on_message_bytes_transmitted;
    Function<void(Error)> on_error;
    Function<void(u16 code, ByteString reason, bool was_clean)> on_close;
    Function<void()> on_ready_state_change;

    void did_open(Badge<RequestClient>);
    void did_receive(Badge<RequestClient>, ByteBuffer, bool is_text, bool is_final_part);
    void did_transmit(Badge<RequestClient>, u64 message_byte_count, u64 fragment_count);
    void did_error(Badge<RequestClient>, i32);
    void did_close(Badge<RequestClient>, u16, ByteString, bool);
    void detach_from_client(Badge<RequestClient>);

    // Closes the connection, if that wasn't asked for yet, and hands every message that waits here over to
    // RequestServer, which goes on sending them once the client is gone. If there's no room for them, they're lost, and
    // the connection ends without a Close frame.
    void finish(Badge<RequestClient>, bool has_room);

    Optional<Utf16String> const& frame_site() const { return m_frame_site; }
    // How much room RequestServer needs for this to finish: for the messages that wait here, if any, and for what it
    // may still have to write.
    u64 finishing_size() const { return m_unsent_size == 0 ? 0 : m_unsent_size + m_unwritten_size; }

private:
    // How much of the messages to send RequestServer takes at a time. The rest waits here, so that it's the process
    // that sends the messages which holds them until the server reads them.
    // NB: These must match MAXIMUM_UNWRITTEN_MESSAGE_SIZE and FRAGMENT_OVERHEAD in LibWebSocket.
    static constexpr u64 MAXIMUM_UNWRITTEN_SIZE = 1 * MiB;
    static constexpr u64 FRAGMENT_OVERHEAD = 64;
    static constexpr size_t MAXIMUM_FRAGMENT_SIZE = 256 * KiB;
    static constexpr AK::Duration QUEUED_CLOSE_TIMEOUT = AK::Duration::from_seconds(30);

    // RequestServer stops reading while this process has too much of the messages left to take, so it hears of what was
    // taken each time it adds up to this much, or to this many parts.
    // NB: Both must stay well below MAXIMUM_UNTAKEN_SIZE in RequestServer, where each part has an overhead of 64 bytes.
    static constexpr u64 REPORTED_SIZE = 256 * KiB;
    static constexpr u64 REPORTED_PART_COUNT = 4096;

    struct QueuedMessage {
        ByteBuffer data;
        size_t sent_size { 0 };
        bool is_text { false };
    };

    struct CloseRequest {
        u16 code { 0 };
        ByteString reason;
    };

    WebSocket(RequestClient&, u64 websocket_id, Optional<Utf16String> frame_site);
    ~WebSocket();

    friend class RefCounted<WebSocket>;

    static u64 size_with_overhead(size_t message_size);

    bool send_fragments(ReadonlyBytes, size_t& sent_size, bool is_text);
    void send_queue();
    void hand_over_queue();
    void send_close_request();
    void discard_queue();

    WeakPtr<RequestClient> m_client;
    ReadyState m_ready_state { ReadyState::Connecting };
    ByteString m_subprotocol;
    u64 m_websocket_id { 0 };
    Optional<Utf16String> m_frame_site;

    Queue<QueuedMessage, 64> m_queued_messages;
    u64 m_unsent_size { 0 };
    u64 m_unwritten_size { 0 };
    bool m_has_discarded_messages { false };
    Optional<CloseRequest> m_queued_close_request;
    RefPtr<Core::Timer> m_queued_close_timer;

    ByteBuffer m_unfinished_message;
    u64 m_unreported_byte_count { 0 };
    u64 m_unreported_part_count { 0 };
};

}
