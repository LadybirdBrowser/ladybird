/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What LibCore/Platform/ThreadQoS.cpp calls.

use ak::thread_qos::{ThreadQoS, set_current_thread_qos};

/// Answers 0, or the system's error code.
#[unsafe(no_mangle)]
extern "C" fn core_set_current_thread_qos(qos: u8, relative_priority: i32) -> i32 {
    let qos = ThreadQoS::from_raw(qos).expect("C++ passes a class it has in common with Rust");
    match set_current_thread_qos(qos, relative_priority) {
        Ok(()) => 0,
        Err(error) => error.raw_os_error().unwrap_or(INVALID_ARGUMENT),
    }
}

/// The class of <sys/qos.h>, for the attributes that a thread is created with.
#[cfg(target_vendor = "apple")]
#[unsafe(no_mangle)]
extern "C" fn core_qos_class(qos: u8) -> u32 {
    let qos = ThreadQoS::from_raw(qos).expect("C++ passes a class it has in common with Rust");
    ak::thread_qos::qos_class(qos) as u32
}

#[cfg(unix)]
const INVALID_ARGUMENT: i32 = libc::EINVAL;
/// ERROR_INVALID_PARAMETER
#[cfg(windows)]
const INVALID_ARGUMENT: i32 = 87;
