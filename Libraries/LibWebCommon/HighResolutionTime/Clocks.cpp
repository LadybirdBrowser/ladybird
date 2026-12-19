/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Time.h>
#include <LibWebCommon/HighResolutionTime/Clocks.h>
#include <LibWebCommon/RustFFI.h>

namespace Web::HighResolutionTime {

// https://w3c.github.io/hr-time/#dfn-coarsen-time
DOMHighResTimeStamp coarsen_time(DOMHighResTimeStamp timestamp, HTML::CanUseCrossOriginIsolatedAPIs cross_origin_isolated_capability)
{
    return FFI::high_resolution_time_coarsen_time(timestamp, cross_origin_isolated_capability == HTML::CanUseCrossOriginIsolatedAPIs::Yes);
}

// https://w3c.github.io/hr-time/#dfn-coarsened-shared-current-time
DOMHighResTimeStamp coarsened_shared_current_time(HTML::CanUseCrossOriginIsolatedAPIs cross_origin_isolated_capability)
{
    return FFI::high_resolution_time_coarsened_shared_current_time(cross_origin_isolated_capability == HTML::CanUseCrossOriginIsolatedAPIs::Yes);
}

// https://w3c.github.io/hr-time/#wall-clock-unsafe-current-time
DOMHighResTimeStamp wall_clock_unsafe_current_time()
{
    return UnixDateTime::now().to_seconds_f64() * 1000.0;
}

// https://w3c.github.io/hr-time/#dfn-unsafe-shared-current-time
DOMHighResTimeStamp unsafe_shared_current_time()
{
    return FFI::high_resolution_time_unsafe_shared_current_time();
}

// https://w3c.github.io/hr-time/#dfn-estimated-monotonic-time-of-the-unix-epoch
DOMHighResTimeStamp estimated_monotonic_time_of_the_unix_epoch()
{
    // Each group of environment settings objects that could possibly communicate in any way
    // has an estimated monotonic time of the Unix epoch, a moment on the monotonic clock,
    // whose value is initialized by the following steps:
    // AD-HOC: The estimate is initialized once per process, since nothing shares it between processes, though
    //         environment settings objects in different processes can communicate.
    static DOMHighResTimeStamp const estimated_monotonic_time = [] {
        // 1. Let wall time be the wall clock's unsafe current time.
        auto wall_time = wall_clock_unsafe_current_time();

        // 2. Let monotonic time be the monotonic clock's unsafe current time.
        auto monotonic_time = unsafe_shared_current_time();

        // 3. Let epoch time be monotonic time - (wall time - Unix epoch)
        auto epoch_time = monotonic_time - (wall_time - 0);

        // 4. Initialize the estimated monotonic time of the Unix epoch to the result of calling coarsen time with
        //    epoch time
        return coarsen_time(epoch_time);
    }();
    return estimated_monotonic_time;
}

}
