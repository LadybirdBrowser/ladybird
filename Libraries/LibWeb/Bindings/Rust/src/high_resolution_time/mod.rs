/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! High Resolution Time, https://w3c.github.io/hr-time/

use libwebcommon_rust::high_resolution_time::clocks::coarsen_time;

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;

pub(crate) mod performance;

/// https://w3c.github.io/hr-time/#dfn-relative-high-resolution-time
pub(crate) fn relative_high_resolution_time(
    time: f64,
    time_origin: f64,
    cross_origin_isolated_capability: bool,
) -> f64 {
    // 1. Let coarse time be the result of calling coarsen time with time and global’s relevant settings object’s
    //    cross-origin isolated capability.
    let coarse_time = coarsen_time(time, cross_origin_isolated_capability);

    // 2. Return the relative high resolution coarse time for coarse time and global.
    // https://w3c.github.io/hr-time/#dfn-relative-high-resolution-coarse-time
    // The relative high resolution coarse time given a moment from the monotonic clock coarseTime and a global object
    // global, is the duration from global’s relevant settings object’s time origin to coarseTime.
    coarse_time - time_origin
}

#[unsafe(no_mangle)]
pub extern "C" fn web_high_resolution_time_relative_high_resolution_time(
    time: f64,
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) -> f64 {
    let settings = CppEnvironmentSettingsObject::from_lent(settings);
    relative_high_resolution_time(
        time,
        settings.time_origin(),
        settings.cross_origin_isolated_capability(),
    )
}
