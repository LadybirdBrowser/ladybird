/*
 * Copyright (c) 2024, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Encoder.h>
#include <LibIPC/Limits.h>
#include <LibIPC/Message.h>
#include <LibIPC/ThreadSafeMessagePoster.h>

namespace IPC {

Optional<MessageHeader> MessageHeader::read(ReadonlyBytes bytes)
{
    if (bytes.size() < SIZE)
        return {};
    MessageHeader header;
    __builtin_memcpy(&header, bytes.data(), SIZE);
    return header;
}

template<>
ErrorOr<void> encode(Encoder& encoder, MessageHeader const& header)
{
    TRY(encoder.encode(header.endpoint_magic));
    TRY(encoder.encode(header.message_id));
    return encoder.encode(header.request_id);
}

MessageBuffer::MessageBuffer()
{
}

MessageBuffer MessageBuffer::for_shared_memory()
{
    MessageBuffer buffer;
    buffer.m_maximum_data_size = NumericLimits<size_t>::max();
    return buffer;
}

ErrorOr<void> MessageBuffer::append_data(u8 const* values, size_t count)
{
    if (is_too_big_to_send() || count > m_maximum_data_size - m_data.size()) {
        set_too_big_to_send();
        return {};
    }
    TRY(m_data.try_append(values, count));
    return {};
}

ErrorOr<void> MessageBuffer::append_attachment(Attachment attachment)
{
    if (m_is_too_big_to_send || m_attachments.size() == MAX_MESSAGE_FD_COUNT) {
        set_too_big_to_send();
        return {};
    }
    TRY(m_attachments.try_append(move(attachment)));
    return {};
}

bool MessageBuffer::is_too_big_to_send() const
{
    return m_is_too_big_to_send || m_data.size() > m_maximum_data_size || m_attachments.size() > MAX_MESSAGE_FD_COUNT;
}

void MessageBuffer::set_request_id(u64 request_id)
{
    VERIFY(m_data.size() >= MessageHeader::SIZE);
    __builtin_memcpy(m_data.data() + offsetof(MessageHeader, request_id), &request_id, sizeof(request_id));
}

void MessageBuffer::abandon_request_if_too_big_to_send()
{
    if (!is_too_big_to_send())
        return;
    dbgln("IPC: Letting go of a request, as the response is too big to send");
    MessageHeader abandonment { header()->endpoint_magic, ABANDONED_REQUEST_MESSAGE_ID };
    *this = MessageBuffer {};
    Encoder encoder { *this };
    MUST(encoder.encode(abandonment));
}

ErrorOr<void> MessageBuffer::transfer_message(Transport& transport)
{
    if (is_too_big_to_send()) {
        // The peer can't tell that a message is missing, and may wait for it forever. So, this ends the connection — and
        // its owner hears about that from the event loop, as it does when the peer goes away.
        dbgln("IPC: Closing a connection, as a message is too big to send");
        transport.close();
        return Error::from_string_literal("The message is too big to send");
    }

    TRY(transport.post_message(take_data(), m_attachments));
    return {};
}

Message::Message() = default;
Message::~Message() = default;

RefPtr<ThreadSafeMessagePoster> Message::reply_poster() const
{
    return m_reply_poster;
}

void Message::set_reply_poster(NonnullRefPtr<ThreadSafeMessagePoster> reply_poster)
{
    m_reply_poster = move(reply_poster);
}

}
