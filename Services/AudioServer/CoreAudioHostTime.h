/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Assertions.h>
#include <AK/Time.h>

#include <mach/mach_time.h>

namespace Audio {

inline i64 host_ticks_to_nanoseconds(u64 ticks)
{
    static mach_timebase_info_data_t const timebase = [] {
        mach_timebase_info_data_t info;
        VERIFY(mach_timebase_info(&info) == KERN_SUCCESS);
        return info;
    }();
    return static_cast<i64>(ticks * timebase.numer / timebase.denom);
}

// A CoreAudio host time stamp, which is on the clock of mach_absolute_time(), as a MonotonicTime.
inline MonotonicTime monotonic_time_at_host_time(u64 host_time)
{
    auto now = MonotonicTime::now();
    auto host_now = mach_absolute_time();
    if (host_time >= host_now)
        return now + AK::Duration::from_nanoseconds(host_ticks_to_nanoseconds(host_time - host_now));
    return now - AK::Duration::from_nanoseconds(host_ticks_to_nanoseconds(host_now - host_time));
}

}
