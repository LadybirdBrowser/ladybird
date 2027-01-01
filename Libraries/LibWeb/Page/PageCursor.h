/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/Function.h>
#include <AK/Mutex.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <LibGfx/Cursor.h>
#include <LibWeb/Export.h>

namespace Web {

// The cursor a page asks its client to show. The main thread asks for one as it handles the pointer, and so does a hover
// of the render clock while a task runs, on the Render thread. Each asks under one lock, so the client is left
// showing the cursor asked for last.
class WEB_API PageCursor final : public AtomicRefCounted<PageCursor> {
public:
    // Asks the client to show a cursor, from any thread.
    using Send = Function<void(Gfx::Cursor const&)>;

    static NonnullRefPtr<PageCursor> create() { return adopt_ref(*new PageCursor); }

    Gfx::Cursor current() const;

    // Asks the client to show `cursor`, where the cursor asked for last is another. Answers the number of the request.
    // With `replaces`, the number of an earlier request, this asks for nothing once there was a later one, and answers 0.
    u64 request(Gfx::Cursor const&, Optional<u64> replaces = {});
    u64 last_request() const;

    // What asks the client from now on. None asks nothing.
    void set_send(Send);

private:
    PageCursor() = default;

    mutable Mutex m_mutex;
    Gfx::Cursor m_current { Gfx::StandardCursor::Arrow };
    u64 m_last_request { 0 };
    Send m_send;
};

}
