/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Time.h>
#include <AK/Vector.h>

namespace Compositing {

// When one end lately lost its connections to a Compositor that lives on. What it sends can be what each of them ends
// over, so it does not get another one without end.
class ConnectionLosses {
public:
    bool may_reconnect_after_another()
    {
        auto now = MonotonicTime::now();
        m_times.remove_all_matching([&](auto time) { return now - time >= AK::Duration::from_seconds(10); });
        m_times.append(now);
        return m_times.size() <= 3;
    }

    void forget() { m_times.clear(); }

private:
    Vector<MonotonicTime> m_times;
};

}
