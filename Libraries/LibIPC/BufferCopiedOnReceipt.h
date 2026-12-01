/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Span.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibIPC/Forward.h>

namespace IPC {

// A shared buffer that its receiver decodes into a copy of its own. The sender can still write to the buffer it sent,
// so a receiver that parses or validates the bytes takes this instead of the buffer. Copying it seals the sender's
// buffer against changes of its size.
class BufferCopiedOnReceipt {
public:
    // A receiver does not copy a buffer that is larger than this.
    static constexpr size_t MAX_SIZE = 1 * GiB;

    BufferCopiedOnReceipt() = default;
    BufferCopiedOnReceipt(Core::AnonymousBuffer buffer)
        : m_buffer(move(buffer))
    {
    }

    bool is_valid() const { return m_buffer.is_valid(); }
    ReadonlyBytes bytes() const LIFETIME_BOUND { return m_buffer.bytes(); }
    Core::AnonymousBuffer const& buffer() const LIFETIME_BOUND { return m_buffer; }

private:
    Core::AnonymousBuffer m_buffer;
};

template<>
ErrorOr<void> encode(Encoder&, BufferCopiedOnReceipt const&);

template<>
ErrorOr<BufferCopiedOnReceipt> decode(Decoder&);

}
