/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/Span.h>
#include <AK/StringView.h>
#include <AK/Vector.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/Forward.h>
#include <LibIPC/Limits.h>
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

// The message ID of a response, on any endpoint, that says that the peer let go of the request without answering it.
constexpr inline i32 ABANDONED_REQUEST_MESSAGE_ID = 0;
// The message ID, on the endpoint of a request, that says that the peer waits for the response no longer. The request is
// still answered, or let go of, so that the peer knows that the number is out of use.
constexpr inline i32 CANCELLED_REQUEST_MESSAGE_ID = -1;

template<>
ErrorOr<void> encode(Encoder&, MessageHeader const&);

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

    // Numbers a request, or the response to one. The message must have been encoded with its header.
    void set_request_id(u64);

    // What is encoded is lost once it's too big, so only the header can still be read then.
    void set_too_big_to_send() { m_is_too_big_to_send = true; }
    bool is_too_big_to_send() const;

    // Turns a response that's too big to send into one that lets go of the request.
    void abandon_request_if_too_big_to_send();

    // Closes the transport if the message is too big to send.
    ErrorOr<void> transfer_message(Transport& transport);

    Optional<MessageHeader> header() const { return MessageHeader::read(m_data); }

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

    virtual ~Message();

    virtual u32 endpoint_magic() const = 0;
    virtual int message_id() const = 0;
    virtual StringView message_name() const = 0;
    virtual ErrorOr<MessageBuffer> encode() const = 0;

    // The request ID that the message arrived with; see MessageHeader.
    u64 request_id() const { return m_request_id; }
    void set_request_id(u64 request_id) { m_request_id = request_id; }

    // Posts the response to this request from any thread. The connection sets it before the handler gets the request.
    // Null if the peer waits for no reply.
    RefPtr<ThreadSafeMessagePoster> reply_poster() const;
    void set_reply_poster(NonnullRefPtr<ThreadSafeMessagePoster>);

protected:
    Message();

private:
    u64 m_request_id { 0 };
    RefPtr<ThreadSafeMessagePoster> m_reply_poster;
};

}
