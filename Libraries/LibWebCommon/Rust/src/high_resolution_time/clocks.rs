/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::time::MonotonicTime;

/// https://w3c.github.io/hr-time/#dfn-coarsen-time
pub fn coarsen_time(timestamp: f64, cross_origin_isolated_capability: bool) -> f64 {
    // 1. Let time resolution be 100 microseconds, or a higher implementation-defined value.
    let mut coarsening_factor = 10.0;

    // 2. If crossOriginIsolatedCapability is true, set time resolution to be 5 microseconds, or a higher
    //    implementation-defined value.
    if cross_origin_isolated_capability {
        coarsening_factor = 200.0;
    }

    // 3. In an implementation-defined manner, coarsen and potentially jitter timestamp such that its resolution will
    //    not exceed time resolution.
    let bucket = (timestamp * coarsening_factor).floor();
    let mut timestamp = bucket / coarsening_factor;
    // NB: Division can represent the exact bucket boundary slightly below its intended value. Move such a result up
    //     by one representable value so that coarsening it again does not select the previous bucket.
    if (timestamp * coarsening_factor).floor() < bucket {
        timestamp = timestamp.next_up();
    }

    // FIXME: Applying jitter to the coarsened timestamp here may decrease our susceptibility to timing attacks.

    // 4. Return timestamp as a moment.
    timestamp
}

/// https://w3c.github.io/hr-time/#dfn-coarsened-shared-current-time
pub fn coarsened_shared_current_time(cross_origin_isolated_capability: bool) -> f64 {
    // The coarsened shared current time given an optional boolean crossOriginIsolatedCapability (default false), must
    // return the result of calling coarsen time with the unsafe shared current time and crossOriginIsolatedCapability.
    coarsen_time(unsafe_shared_current_time(), cross_origin_isolated_capability)
}

/// https://w3c.github.io/hr-time/#dfn-unsafe-shared-current-time
pub fn unsafe_shared_current_time() -> f64 {
    // The unsafe shared current time must return the unsafe current time of the monotonic clock.
    MonotonicTime::now().to_seconds_f64() * 1000.0
}

#[unsafe(no_mangle)]
pub extern "C" fn high_resolution_time_coarsen_time(timestamp: f64, cross_origin_isolated_capability: bool) -> f64 {
    coarsen_time(timestamp, cross_origin_isolated_capability)
}

#[unsafe(no_mangle)]
pub extern "C" fn high_resolution_time_coarsened_shared_current_time(cross_origin_isolated_capability: bool) -> f64 {
    coarsened_shared_current_time(cross_origin_isolated_capability)
}

#[unsafe(no_mangle)]
pub extern "C" fn high_resolution_time_unsafe_shared_current_time() -> f64 {
    unsafe_shared_current_time()
}
