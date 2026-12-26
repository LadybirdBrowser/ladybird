/*
 * Copyright (c) 2024, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Limits.h>
#include <LibIPC/Message.h>

namespace IPC {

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

}
