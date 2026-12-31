/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What LibCore/Platform/ProcessPriority.cpp calls.

/// Lets every other process go before the process with the given ID, or ends that. Answers 0, or the system's error
/// code.
#[unsafe(no_mangle)]
extern "C" fn core_set_process_in_background(process_id: i32, in_background: bool) -> i32 {
    match platform::set_process_in_background(process_id, in_background) {
        Ok(()) => 0,
        Err(error) => error.raw_os_error().unwrap_or(-1),
    }
}

#[cfg(target_vendor = "apple")]
mod platform {
    use std::io;

    // NB: The kernel runs all threads of such a process below those of any other class, whatever their own is, and
    //     gives them their own class again afterwards. It asks for no right to the process but the same user.
    pub(super) fn set_process_in_background(process_id: i32, in_background: bool) -> io::Result<()> {
        let process_id = libc::id_t::try_from(process_id).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
        // NB: The system takes 0 for the calling process.
        if process_id == 0 {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        let priority = if in_background { libc::PRIO_DARWIN_BG } else { 0 };
        // SAFETY: The call only changes how the process is scheduled.
        if unsafe { libc::setpriority(libc::PRIO_DARWIN_PROCESS, process_id, priority) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(windows)]
mod platform {
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::Threading::{
        BELOW_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, OpenProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE, PROCESS_SET_INFORMATION,
        ProcessPowerThrottling, SetPriorityClass, SetProcessInformation,
    };

    pub(super) fn set_process_in_background(process_id: i32, in_background: bool) -> io::Result<()> {
        // SAFETY: The call only makes a handle.
        let process = unsafe { OpenProcess(PROCESS_SET_INFORMATION, 0, process_id.cast_unsigned()) };
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: Nothing else owns the new handle.
        let process = unsafe { OwnedHandle::from_raw_handle(process) };

        let priority_class = if in_background {
            BELOW_NORMAL_PRIORITY_CLASS
        } else {
            NORMAL_PRIORITY_CLASS
        };
        // SAFETY: The handle is live for the call.
        if unsafe { SetPriorityClass(process.as_raw_handle(), priority_class) } == 0 {
            return Err(io::Error::last_os_error());
        }

        // NB: Naming the setting in neither mask leaves the choice to the system.
        let mask = if in_background {
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED
        } else {
            0
        };
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: mask,
            StateMask: mask,
        };
        // SAFETY: The handle and the state are live for the call, and the state has the type that the class asks for.
        let succeeded = unsafe {
            SetProcessInformation(
                process.as_raw_handle(),
                ProcessPowerThrottling,
                (&raw const state).cast(),
                size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
            )
        };
        if succeeded == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

// NB: Linux lets an ordinary process lower another one of its user, but not raise it again. LibWebView asks systemd to
//     move its processes to another control group instead.
#[cfg(not(any(target_vendor = "apple", windows)))]
mod platform {
    use std::io;

    #[expect(clippy::unnecessary_wraps, reason = "the call can fail on other platforms")]
    pub(super) fn set_process_in_background(_: i32, _: bool) -> io::Result<()> {
        Ok(())
    }
}
