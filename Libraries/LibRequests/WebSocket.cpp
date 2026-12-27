/*
 * Copyright (c) 2021, Dex♪ <dexes.ttp@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <LibRequests/RequestClient.h>
#include <LibRequests/WebSocket.h>
#include <LibWebSocket/WebSocket.h>

namespace Requests {

WebSocket::WebSocket(RequestClient& client, u64 websocket_id, Optional<Utf16String> frame_site)
    : m_client(client)
    , m_websocket_id(websocket_id)
    , m_frame_site(move(frame_site))
{
}

WebSocket::~WebSocket() = default;

WebSocket::ReadyState WebSocket::ready_state()
{
    return m_ready_state;
}

void WebSocket::set_ready_state(ReadyState ready_state)
{
    if (m_ready_state == ready_state)
        return;
    m_ready_state = ready_state;
    if (ready_state == ReadyState::Closing || ready_state == ReadyState::Closed) {
        discard_queue();
        m_unfinished_message.clear();
    }
    if (on_ready_state_change)
        on_ready_state_change();
}

ByteString WebSocket::subprotocol_in_use()
{
    return m_subprotocol;
}

void WebSocket::set_subprotocol_in_use(ByteString subprotocol)
{
    m_subprotocol = move(subprotocol);
}

void WebSocket::send(ReadonlyBytes binary_or_text_message, bool is_text)
{
    if (!m_client || m_ready_state != ReadyState::Open || m_queued_close_request.has_value())
        return;

    size_t sent_size = 0;
    if (m_queued_messages.is_empty() && send_fragments(binary_or_text_message, sent_size, is_text))
        return;
    m_queued_messages.enqueue(QueuedMessage {
        .data = MUST(ByteBuffer::copy(binary_or_text_message.slice(sent_size))),
        .is_text = is_text,
    });
    m_unsent_size += size_with_overhead(binary_or_text_message.size() - sent_size);
}

u64 WebSocket::size_with_overhead(size_t message_size)
{
    auto fragment_count = max<u64>(ceil_div(message_size, MAXIMUM_FRAGMENT_SIZE), 1);
    return message_size + fragment_count * FRAGMENT_OVERHEAD;
}

// Sends as much of the message from sent_size on as RequestServer takes for now, and returns whether that was the rest.
bool WebSocket::send_fragments(ReadonlyBytes message, size_t& sent_size, bool is_text)
{
    do {
        auto fragment = message.slice(sent_size, min(MAXIMUM_FRAGMENT_SIZE, message.size() - sent_size));
        auto size = fragment.size() + FRAGMENT_OVERHEAD;
        if (m_unwritten_size + size > MAXIMUM_UNWRITTEN_SIZE)
            return false;
        m_unwritten_size += size;
        sent_size += fragment.size();
        m_client->async_websocket_send(m_websocket_id, is_text, fragment, sent_size == message.size());
    } while (sent_size < message.size());
    return true;
}

void WebSocket::send_queue()
{
    while (!m_queued_messages.is_empty()) {
        auto& message = m_queued_messages.head();
        m_unsent_size -= size_with_overhead(message.data.size() - message.sent_size);
        if (!send_fragments(message.data, message.sent_size, message.is_text)) {
            m_unsent_size += size_with_overhead(message.data.size() - message.sent_size);
            return;
        }
        m_queued_messages.dequeue();
    }
    if (m_queued_close_request.has_value())
        send_close_request();
}

void WebSocket::send_close_request()
{
    auto close_request = m_queued_close_request.release_value();
    discard_queue();
    m_client->async_websocket_close(m_websocket_id, close_request.code, move(close_request.reason));
}

void WebSocket::discard_queue()
{
    if (!m_queued_messages.is_empty())
        m_has_discarded_messages = true;
    m_queued_messages.clear();
    m_unsent_size = 0;
    m_queued_close_request.clear();
    if (m_queued_close_timer)
        m_queued_close_timer->stop();
}

void WebSocket::send(StringView text_message)
{
    send(text_message.bytes(), true);
}

void WebSocket::close(u16 code, ByteString reason)
{
    if (!m_client || m_queued_close_request.has_value())
        return;
    m_queued_close_request = CloseRequest { code, move(reason) };
    if (m_queued_messages.is_empty())
        return send_close_request();

    // NB: Nothing waits for a server that has stopped reading, so the messages that it hasn't taken are dropped then.
    //     Without them, the connection can't be closed cleanly.
    if (!m_queued_close_timer) {
        m_queued_close_timer = Core::Timer::create_single_shot(QUEUED_CLOSE_TIMEOUT, [this] {
            discard_queue();
            if (m_client)
                m_client->async_websocket_give_up(m_websocket_id);
        });
    }
    m_queued_close_timer->restart();
}

void WebSocket::finish(Badge<RequestClient>, bool has_room)
{
    if (!m_client || m_ready_state == ReadyState::Closed)
        return;
    if (!m_queued_close_request.has_value())
        close(to_underlying(::WebSocket::CloseStatusCode::GoingAway));
    if (m_queued_messages.is_empty())
        return;

    if (has_room)
        hand_over_queue();
    // NB: Without a client, this sends no Close frame later on either, which would hide that messages are missing.
    discard_queue();
    m_client = nullptr;
}

// NB: This doesn't wait for an answer: RequestServer may be too busy to give one before this process has to end.
void WebSocket::hand_over_queue()
{
    Vector<RequestServer::WebSocketFragment> fragments;
    m_unwritten_size += m_unsent_size;
    while (!m_queued_messages.is_empty()) {
        auto message = m_queued_messages.dequeue();
        do {
            auto data = message.data.bytes().slice(message.sent_size, min(MAXIMUM_FRAGMENT_SIZE, message.data.size() - message.sent_size));
            message.sent_size += data.size();
            fragments.append({ MUST(ByteBuffer::copy(data)), message.is_text, message.sent_size == message.data.size() });
        } while (message.sent_size < message.data.size());
    }
    auto close_request = m_queued_close_request.release_value();
    m_client->async_websocket_finish(m_websocket_id, move(fragments), close_request.code, move(close_request.reason));
}

void WebSocket::did_open(Badge<RequestClient>)
{
    if (on_open)
        on_open();
}

void WebSocket::did_receive(Badge<RequestClient>, ByteBuffer part, bool is_text, bool is_final_part)
{
    if (!m_client || m_ready_state != ReadyState::Open)
        return;

    m_unreported_byte_count += part.size();
    ++m_unreported_part_count;
    if (m_unreported_byte_count >= REPORTED_SIZE || m_unreported_part_count >= REPORTED_PART_COUNT)
        m_client->async_websocket_took_message_data(m_websocket_id, exchange(m_unreported_byte_count, 0), exchange(m_unreported_part_count, 0));

    if (m_unfinished_message.is_empty()) {
        m_unfinished_message = move(part);
    } else if (auto result = m_unfinished_message.try_append(part); result.is_error()) {
        // NB: A WebSocket can't skip a message — so, the connection closes with 1009 (message too big) instead. And the
        // Closing state keeps the messages that are already on their way here from reaching the page.
        dbgln("WebSocket: Failed to add {} bytes to a message of {} bytes: {}", part.size(), m_unfinished_message.size(), result.error());
        set_ready_state(ReadyState::Closing);
        if (on_error)
            on_error(Error::ServerClosedSocket);
        close(1009, "Message too big");
        return;
    }
    if (!is_final_part)
        return;
    auto message = exchange(m_unfinished_message, {});
    if (on_message)
        on_message(WebSocket::Message { move(message), is_text });
}

void WebSocket::did_transmit(Badge<RequestClient>, u64 message_byte_count, u64 fragment_count)
{
    m_unwritten_size -= message_byte_count + fragment_count * FRAGMENT_OVERHEAD;
    if (m_queued_close_request.has_value())
        m_queued_close_timer->restart();
    send_queue();

    if (on_message_bytes_transmitted)
        on_message_bytes_transmitted(message_byte_count);
}

void WebSocket::did_error(Badge<RequestClient>, i32 error_code)
{
    if (on_error)
        on_error((WebSocket::Error)error_code);
}

void WebSocket::did_close(Badge<RequestClient>, u16 code, ByteString reason, bool was_clean)
{
    // AD-HOC: By RFC 6455, a close is clean if it comes after a closing handshake. But the server may start one while
    //         messages wait here, or are on their way to it. Those are lost then, so the close isn't reported as clean.
    if (on_close)
        on_close(code, move(reason), was_clean && !m_has_discarded_messages && m_unwritten_size == 0);
}

void WebSocket::detach_from_client(Badge<RequestClient>)
{
    discard_queue();
    m_client = nullptr;
}

}
