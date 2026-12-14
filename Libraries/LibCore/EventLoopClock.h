/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <AK/Time.h>
#include <LibCore/Export.h>

namespace Core {

class CORE_API EventLoopClock {
public:
    static MonotonicTime now();
    static bool is_controlled();
    static u64 controller_id();
    static void sleep_until(MonotonicTime);
};

class CORE_API ControlledEventLoopClock {
    AK_MAKE_NONCOPYABLE(ControlledEventLoopClock);
    AK_MAKE_NONMOVABLE(ControlledEventLoopClock);

public:
    explicit ControlledEventLoopClock(AK::Duration wake_latency = {});
    ~ControlledEventLoopClock();

    void advance(AK::Duration);
};

}
