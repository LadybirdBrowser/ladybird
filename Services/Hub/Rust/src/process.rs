/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::rust_panic::abort_on_panic;
use std::ffi::c_char;

// LibMain lends the arguments and keeps the WebView::Application and any error it returns alive for this call.
/// cbindgen:ignore
#[repr(C)]
pub struct Process {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Default)]
pub struct Startup {
    pub browser_is_unresponsive: bool,
    pub unresponsive_browser_exit_status: i32,
    pub should_exit_after_profile_coordination: bool,
    pub headless: bool,
}

unsafe extern "C" {
    pub fn hub_create_application(process: *mut Process, startup: *mut Startup) -> bool;
    pub fn hub_connect_to_ui(process: *mut Process) -> bool;
    pub fn hub_execute_application(process: *mut Process) -> i32;
}

impl Process {
    fn run(&mut self) -> i32 {
        let mut startup = Startup::default();
        // SAFETY: LibMain lends the process until run returns. The calls run on the main thread in startup order.
        if !unsafe { hub_create_application(self, &raw mut startup) } {
            return 1;
        }
        if startup.browser_is_unresponsive {
            ak::warnln!("Ladybird is already running with this profile, but it is not responding");
            return startup.unresponsive_browser_exit_status;
        }
        if startup.should_exit_after_profile_coordination {
            ak::outln!("Opening in existing process");
            return 0;
        }

        // SAFETY: The application is initialized and only a graphical browser has a UI to serve.
        if !startup.headless && !unsafe { hub_connect_to_ui(self) } {
            return 1;
        }
        // SAFETY: All connections are in place and the application lives until its event loop returns.
        unsafe { hub_execute_application(self) }
    }
}

/// # Safety
///
/// LibMain must lend its process and null-terminated command line arguments for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hub_run(process: &mut Process, arguments: ak::Span<'_, *mut c_char>) -> i32 {
    abort_on_panic(|| {
        // NB: Start watching before parsing the arguments, as that is where the Hub may begin to wait.
        crate::ui_exit::end_with_ui_process(arguments.as_slice().iter().map(|&argument| {
            // SAFETY: LibMain lends the null-terminated command line arguments for the call.
            unsafe { std::ffi::CStr::from_ptr(argument) }.to_bytes()
        }));
        process.run()
    })
}
