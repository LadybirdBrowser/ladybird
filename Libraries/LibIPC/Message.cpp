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

ErrorOr<void> MessageBuffer::append_data(u8 const* values, size_t count)
{
    TRY(m_data.try_append(values, count));
    return {};
}

ErrorOr<void> MessageBuffer::append_attachment(Attachment attachment)
{
    TRY(m_attachments.try_append(move(attachment)));
    return {};
}

void MessageBuffer::set_request_id(u64 request_id)
{
    VERIFY(m_data.size() >= MessageHeader::SIZE);
    __builtin_memcpy(m_data.data() + offsetof(MessageHeader, request_id), &request_id, sizeof(request_id));
}

ErrorOr<void> MessageBuffer::transfer_message(Transport& transport)
{
    VERIFY(m_data.size() <= MAX_MESSAGE_PAYLOAD_SIZE);
    VERIFY(m_attachments.size() <= MAX_MESSAGE_FD_COUNT);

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
