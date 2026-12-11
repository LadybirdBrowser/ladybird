/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub fn end_process_after_gpu_device_failure(description: &str) -> ! {
    ak::dbgln!("{description}, ending the process");
    #[cfg(windows)]
    libcore_rust::process::terminate_immediately(1);
    #[cfg(not(windows))]
    {
        // SAFETY: Raising a signal takes no pointers.
        unsafe { libc::raise(libc::SIGKILL) };
        unreachable!();
    }
}
