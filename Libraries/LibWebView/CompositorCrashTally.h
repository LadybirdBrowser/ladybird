/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Types.h>

namespace WebView {

// Which process the Compositor was working for at each of its crashes in quick succession.
class CompositorCrashTally {
public:
    // Takes no child ID for a crash outside the work for any process, or where that is not certain.
    void add_crash(Optional<u64> child_id)
    {
        if (m_crash_count++ == 0)
            m_process_named_by_every_crash = child_id;
        else if (m_process_named_by_every_crash != child_id)
            m_process_named_by_every_crash = {};
    }

    Optional<u64> process_named_by_every_crash() const { return m_process_named_by_every_crash; }

    void clear() { *this = {}; }

private:
    size_t m_crash_count { 0 };
    Optional<u64> m_process_named_by_every_crash;
};

}
