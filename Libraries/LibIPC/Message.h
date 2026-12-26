/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/StringView.h>
#include <AK/Vector.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/Forward.h>
#include <LibIPC/Limits.h>
#include <LibIPC/Transport.h>

namespace IPC {

class MessageBuffer {
public:
    AK_ALLOC_WITH_KMALLOC;

    MessageBuffer();

    // A buffer for shared memory, which can hold more than the payload of a message.
    static MessageBuffer for_shared_memory();

    MessageBuffer(MessageDataType data, Vector<Attachment> attachments)
        : m_data(move(data))
        , m_attachments(move(attachments))
    {
    }

    ErrorOr<void> append_data(u8 const* values, size_t count);

    ErrorOr<void> append_attachment(Attachment);

    // What is encoded is lost once it's too big.
    void set_too_big_to_send() { m_is_too_big_to_send = true; }
    bool is_too_big_to_send() const;

    // Closes the transport if the message is too big to send.
    ErrorOr<void> transfer_message(Transport& transport);

    MessageDataType const& data() const
    {
        VERIFY(!m_is_too_big_to_send);
        return m_data;
    }
    MessageDataType take_data()
    {
        VERIFY(!m_is_too_big_to_send);
        return move(m_data);
    }

    Vector<Attachment> const& attachments() const { return m_attachments; }
    Vector<Attachment> take_attachments() { return move(m_attachments); }

private:
    MessageDataType m_data;
    Vector<Attachment> m_attachments;
    size_t m_maximum_data_size { MAX_MESSAGE_PAYLOAD_SIZE };
    bool m_is_too_big_to_send { false };
};

enum class ErrorCode : u32 {
    PeerDisconnected
};

template<typename Value>
using IPCErrorOr = ErrorOr<Value, ErrorCode>;

class Message {
public:
    AK_ALLOC_WITH_KMALLOC;

    virtual ~Message() = default;

    virtual u32 endpoint_magic() const = 0;
    virtual int message_id() const = 0;
    virtual StringView message_name() const = 0;
    virtual ErrorOr<MessageBuffer> encode() const = 0;

protected:
    Message() = default;
};

}
