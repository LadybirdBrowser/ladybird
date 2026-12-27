/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#[cfg(ladybird_pgo_generate)]
unsafe extern "C" {
    fn ladybird_core_process_write_profile_counters();
}

unsafe extern "C" {
    // The function of LibCore/RustProcessState.h.
    safe fn ladybird_core_process_next_unique_id() -> u64;
}

/// Returns a number that no other call in the process returns, and never zero.
pub fn next_unique_id() -> u64 {
    ladybird_core_process_next_unique_id()
}

/// Ends the process at once, as Core::Process::terminate_immediately() does. Nothing that is registered to run at exit
/// runs, and on Windows, no DLL is told that the process is detaching.
pub fn terminate_immediately(status: i32) -> ! {
    #[cfg(ladybird_pgo_generate)]
    // SAFETY: The function takes no arguments.
    unsafe {
        ladybird_core_process_write_profile_counters();
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        // The CRT's _exit() ends the process with ExitProcess(), whose DLL detach notifications can wait forever on
        // threads that the exit has already ended.
        // SAFETY: The pseudo-handle of the current process is always valid.
        unsafe { TerminateProcess(GetCurrentProcess(), status as u32) };
        unreachable!("TerminateProcess() returned for the current process");
    }
    #[cfg(unix)]
    {
        // SAFETY: _exit() takes no pointers, and ends the process at once.
        unsafe { libc::_exit(status) }
    }
}
