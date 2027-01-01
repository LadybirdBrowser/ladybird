/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Page/PageCursor.h>

namespace Web {

Gfx::Cursor PageCursor::current() const
{
    MutexLocker locker(m_mutex);
    return m_current;
}

u64 PageCursor::last_request() const
{
    MutexLocker locker(m_mutex);
    return m_last_request;
}

u64 PageCursor::request(Gfx::Cursor const& cursor, Optional<u64> replaces)
{
    // FIXME: The image may change even if the hovered node does not.
    MutexLocker locker(m_mutex);
    if (replaces.has_value() && *replaces != m_last_request)
        return 0;
    ++m_last_request;
    if (m_current == cursor)
        return m_last_request;
    m_current = cursor;
    if (m_send)
        m_send(cursor);
    return m_last_request;
}

void PageCursor::set_send(Send send)
{
    MutexLocker locker(m_mutex);
    m_send = move(send);
}

}
