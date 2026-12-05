/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>

namespace Web::ServiceWorker {

// The bytes of a body that wait to be delivered. Taking bytes from the front does not copy the bytes that stay.
class UndeliveredBytes {
public:
    UndeliveredBytes() = default;
    explicit UndeliveredBytes(ByteBuffer bytes)
        : m_bytes(move(bytes))
    {
    }

    [[nodiscard]] size_t size() const { return m_bytes.size() - m_taken_byte_count; }
    [[nodiscard]] bool is_empty() const { return size() == 0; }

    void append(ReadonlyBytes bytes)
    {
        // The bytes that were taken are let go once they are most of the buffer.
        if (m_taken_byte_count > 0 && m_taken_byte_count >= size()) {
            m_bytes = MUST(ByteBuffer::copy(m_bytes.bytes().slice(m_taken_byte_count)));
            m_taken_byte_count = 0;
        }
        m_bytes.append(bytes);
    }

    [[nodiscard]] ByteBuffer take(size_t byte_count)
    {
        VERIFY(byte_count <= size());
        auto taken = MUST(ByteBuffer::copy(m_bytes.bytes().slice(m_taken_byte_count, byte_count)));
        m_taken_byte_count += byte_count;
        if (is_empty())
            clear();
        return taken;
    }

    void clear()
    {
        m_bytes.clear();
        m_taken_byte_count = 0;
    }

private:
    ByteBuffer m_bytes;
    size_t m_taken_byte_count { 0 };
};

}
