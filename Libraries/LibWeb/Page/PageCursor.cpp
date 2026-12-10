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

void PageCursor::request(Gfx::Cursor const& cursor)
{
    // FIXME: This check is only approximate. ImageCursors from the same CursorStyleValue share bitmaps, but may
    //        repaint them. So comparing them does not tell you if they are the same image. Also, the image may
    //        change even if the hovered node does not.
    MutexLocker locker(m_mutex);
    if (m_current == cursor)
        return;
    m_current = cursor;
    if (m_send)
        m_send(cursor);
}

void PageCursor::set_send(Send send)
{
    MutexLocker locker(m_mutex);
    m_send = move(send);
}

}
