/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/StringView.h>
#include <AK/Vector.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/Forward.h>
#include <LibIPC/Transport.h>

namespace IPC {

// What a message starts with: `libipc_rust::wire::MessageHeader`.
struct MessageHeader {
    u32 endpoint_magic { 0 };
    i32 message_id { 0 };
    // The number that the sender of a request gave it, which the response carries back. 0 in any other message.
    u64 request_id { 0 };

    static constexpr size_t SIZE = 16;

    static Optional<MessageHeader> read(ReadonlyBytes);
};
static_assert(sizeof(MessageHeader) == MessageHeader::SIZE);

template<>
ErrorOr<void> encode(Encoder&, MessageHeader const&);

class MessageBuffer {
public:
    AK_ALLOC_WITH_KMALLOC;

    MessageBuffer();

    MessageBuffer(MessageDataType data, Vector<Attachment> attachments)
        : m_data(move(data))
        , m_attachments(move(attachments))
    {
    }

    ErrorOr<void> append_data(u8 const* values, size_t count);

    ErrorOr<void> append_attachment(Attachment);

    // Numbers a request, or the response to one. The message must have been encoded with its header.
    void set_request_id(u64);

    ErrorOr<void> transfer_message(Transport& transport);

    MessageDataType const& data() const { return m_data; }
    MessageDataType take_data() { return move(m_data); }

    Vector<Attachment> const& attachments() const { return m_attachments; }
    Vector<Attachment> take_attachments() { return move(m_attachments); }

private:
    MessageDataType m_data;
    Vector<Attachment> m_attachments;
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

    // The request ID that the message arrived with; see MessageHeader.
    u64 request_id() const { return m_request_id; }
    void set_request_id(u64 request_id) { m_request_id = request_id; }

protected:
    Message() = default;

private:
    u64 m_request_id { 0 };
};

}
