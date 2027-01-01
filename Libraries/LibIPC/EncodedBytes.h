/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Error.h>
#include <AK/MemoryStream.h>
#include <AK/Queue.h>
#include <AK/Span.h>
#include <AK/Vector.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibIPC/Message.h>

namespace IPC {

// For a value that is kept, or goes somewhere without a connection. The bytes lack the attachments that it has.
template<typename T>
ErrorOr<ByteBuffer> encode_to_bytes(T const& value)
{
    MessageBuffer message;
    Encoder encoder { message };
    TRY(encoder.encode(value));
    if (message.is_too_big_to_send())
        return Error::from_string_literal("The value is too big to encode");
    return ByteBuffer::copy(message.data().span());
}

template<typename T>
ErrorOr<T> decode_from_bytes(ReadonlyBytes bytes, Vector<Attachment> attachments_of_value = {})
{
    Queue<Attachment> attachments;
    for (auto& attachment : attachments_of_value)
        attachments.enqueue(move(attachment));
    FixedMemoryStream stream { bytes };
    Decoder decoder { stream, attachments };
    return decoder.decode<T>();
}

}
