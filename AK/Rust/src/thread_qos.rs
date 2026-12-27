/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How soon a thread gets a core when others want one too, and how fast that core runs.
//!
//! Callers say what a thread is for, and this picks what the platform has for that. A thread that another one waits for
//! should not run below it, or any busy thread of another process can keep both waiting. A thread that sets nothing
//! runs at what the platform gives everyone, which on macOS is below `UserInitiated`.

use std::io;

/// Mirrors `Core::Platform::ThreadQoS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ThreadQoS {
    /// Work that a frame, input or sound waits for.
    UserInteractive,
    /// Work that the user waits for, but not within a frame.
    UserInitiated,
    /// What a thread has that asked for nothing.
    Default,
    /// Work that takes a while and that nobody waits for right now.
    Utility,
    /// Work that the user does not know about.
    Background,
}

impl ThreadQoS {
    /// The class that C++ passed as its underlying value.
    pub fn from_raw(raw: u8) -> Option<Self> {
        [
            Self::UserInteractive,
            Self::UserInitiated,
            Self::Default,
            Self::Utility,
            Self::Background,
        ]
        .into_iter()
        .find(|qos| *qos as u8 == raw)
    }
}

/// Runs the calling thread at `qos`. The thread works at any class, so callers may ignore a failure.
///
/// `relative_priority` places the thread below others of its class, from 0 down to -15. Windows has no such steps, and
/// runs a user-interactive thread that asks for one at the priority of the class below.
pub fn set_current_thread_qos(qos: ThreadQoS, relative_priority: i32) -> io::Result<()> {
    if !(-15..=0).contains(&relative_priority) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    platform::set_current_thread_qos(qos, relative_priority)
}

#[cfg(target_vendor = "apple")]
pub use platform::qos_class;

#[cfg(target_vendor = "apple")]
mod platform {
    use super::ThreadQoS;
    use std::io;

    pub fn qos_class(qos: ThreadQoS) -> libc::qos_class_t {
        match qos {
            ThreadQoS::UserInteractive => libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE,
            ThreadQoS::UserInitiated => libc::qos_class_t::QOS_CLASS_USER_INITIATED,
            ThreadQoS::Default => libc::qos_class_t::QOS_CLASS_DEFAULT,
            ThreadQoS::Utility => libc::qos_class_t::QOS_CLASS_UTILITY,
            ThreadQoS::Background => libc::qos_class_t::QOS_CLASS_BACKGROUND,
        }
    }

    pub(super) fn set_current_thread_qos(qos: ThreadQoS, relative_priority: i32) -> io::Result<()> {
        // SAFETY: The call only changes how the calling thread is scheduled.
        match unsafe { libc::pthread_set_qos_class_self_np(qos_class(qos), relative_priority) } {
            0 => Ok(()),
            error => Err(io::Error::from_raw_os_error(error)),
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::ThreadQoS;
    use core::ffi::c_void;
    use std::io;

    const THREAD_PRIORITY_LOWEST: i32 = -2;
    const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;
    const THREAD_PRIORITY_NORMAL: i32 = 0;
    const THREAD_PRIORITY_ABOVE_NORMAL: i32 = 1;

    /// `ThreadPowerThrottling` of `THREAD_INFORMATION_CLASS`.
    const THREAD_POWER_THROTTLING: i32 = 3;
    const THREAD_POWER_THROTTLING_CURRENT_VERSION: u32 = 1;
    const THREAD_POWER_THROTTLING_EXECUTION_SPEED: u32 = 1;

    /// `THREAD_POWER_THROTTLING_STATE`.
    #[repr(C)]
    struct ThreadPowerThrottlingState {
        version: u32,
        control_mask: u32,
        state_mask: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThread() -> *mut c_void;
        fn SetThreadPriority(thread: *mut c_void, priority: i32) -> i32;
        fn SetThreadInformation(thread: *mut c_void, class: i32, information: *const c_void, size: u32) -> i32;
    }

    pub(super) fn set_current_thread_qos(qos: ThreadQoS, relative_priority: i32) -> io::Result<()> {
        let priority = match qos {
            // NB: Threads that run pages ask to be below the UI's, whose main thread has the normal priority.
            ThreadQoS::UserInteractive if relative_priority < 0 => THREAD_PRIORITY_NORMAL,
            ThreadQoS::UserInteractive => THREAD_PRIORITY_ABOVE_NORMAL,
            ThreadQoS::UserInitiated | ThreadQoS::Default => THREAD_PRIORITY_NORMAL,
            ThreadQoS::Utility => THREAD_PRIORITY_BELOW_NORMAL,
            ThreadQoS::Background => THREAD_PRIORITY_LOWEST,
        };
        // SAFETY: The call only changes how the calling thread is scheduled.
        if unsafe { SetThreadPriority(GetCurrentThread(), priority) } == 0 {
            return Err(io::Error::last_os_error());
        }

        // NB: A throttled thread runs on the efficient cores and at their efficient speed. Naming the setting in the
        //     control mask but not in the state mask keeps the system from throttling the thread, and naming it in
        //     neither leaves the choice to the system.
        let (control_mask, state_mask) = match qos {
            ThreadQoS::UserInteractive => (THREAD_POWER_THROTTLING_EXECUTION_SPEED, 0),
            ThreadQoS::UserInitiated | ThreadQoS::Default => (0, 0),
            ThreadQoS::Utility | ThreadQoS::Background => (
                THREAD_POWER_THROTTLING_EXECUTION_SPEED,
                THREAD_POWER_THROTTLING_EXECUTION_SPEED,
            ),
        };
        let state = ThreadPowerThrottlingState {
            version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
            control_mask,
            state_mask,
        };
        // SAFETY: The state is live for the call, and has the layout and size that the class asks for.
        let succeeded = unsafe {
            SetThreadInformation(
                GetCurrentThread(),
                THREAD_POWER_THROTTLING,
                (&raw const state).cast(),
                size_of::<ThreadPowerThrottlingState>() as u32,
            )
        };
        if succeeded == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

// FIXME: Linux lets an ordinary process lower a thread but not raise it, and the sandboxes of our helpers refuse both.
#[cfg(not(any(target_vendor = "apple", windows)))]
mod platform {
    use super::ThreadQoS;
    use std::io;

    #[expect(clippy::unnecessary_wraps, reason = "setting the class can fail on other platforms")]
    pub(super) fn set_current_thread_qos(_: ThreadQoS, _: i32) -> io::Result<()> {
        Ok(())
    }
}
