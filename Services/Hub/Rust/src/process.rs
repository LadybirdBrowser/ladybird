/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::browser::Browser;
use crate::connection::Service;
use crate::rust_panic::abort_on_panic;
use ak::Span;
#[cfg(not(target_vendor = "apple"))]
use libipc_rust::transport::Transport;
use std::ffi::c_char;

// LibMain lends the arguments and keeps the WebView::Application and any error it returns alive for this call.
/// cbindgen:ignore
#[repr(C)]
pub struct Process {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Default)]
pub struct Startup<'a> {
    pub browser_is_unresponsive: bool,
    pub unresponsive_browser_exit_status: i32,
    pub should_exit_after_profile_coordination: bool,
    pub headless: bool,
    pub browser: *const Browser,
    pub ui_mach_server_name: Span<'a, u8>,
}

#[expect(
    improper_ctypes,
    reason = "C++ holds only opaque pointers to the browser and the service"
)]
unsafe extern "C" {
    pub fn hub_create_application(process: *mut Process, startup: *mut Startup<'_>) -> bool;
    #[cfg(windows)]
    pub fn hub_take_ui_pipe(process: *mut Process) -> *mut std::ffi::c_void;
    pub fn hub_execute_application(process: *mut Process, service: Option<&Service>) -> i32;
}

/// # Safety
///
/// LibMain must lend its process and null-terminated command line arguments for the call, before starting
/// other threads. The launcher hands the Hub any inherited UI socket.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hub_run(process: &mut Process, arguments: Span<'_, *mut c_char>) -> i32 {
    abort_on_panic(|| {
        // Take the socket before starting threads or launching helpers. Only a graphical browser that
        // keeps the profile needs the connection, so wait until then to report any error or start IPC.
        #[cfg(all(unix, not(target_vendor = "apple")))]
        // SAFETY: The UI hands us its peer socket and this is still the only thread.
        let socket = unsafe { libipc_rust::startup_transport::take_over_startup_socket() };

        // NB: Start watching before parsing the arguments, as that is where the Hub may begin to wait.
        crate::ui_exit::end_with_ui_process(arguments.as_slice().iter().map(|&argument| {
            // SAFETY: LibMain lends the null-terminated command line arguments for the call.
            unsafe { std::ffi::CStr::from_ptr(argument) }.to_bytes()
        }));

        let mut startup = Startup::default();
        // SAFETY: LibMain lends the process until run returns. The calls run on the main thread in startup order.
        if !unsafe { hub_create_application(process, &raw mut startup) } {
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

        let service = if startup.headless {
            None
        } else {
            #[cfg(all(unix, not(target_vendor = "apple")))]
            let transport = socket.and_then(|socket| Transport::new(socket).map_err(|error| error.to_string()));
            #[cfg(target_vendor = "apple")]
            let transport = std::str::from_utf8(startup.ui_mach_server_name.as_slice())
                .map_err(|error| error.to_string())
                .and_then(libipc_rust::startup_transport::take_over_startup_transport);
            #[cfg(windows)]
            let transport = {
                use libipc_rust::transport_windows::OwnedDescriptor;
                use std::os::windows::io::{FromRawHandle, OwnedHandle};

                // The Hub runs the handle broker. Register the UI with it before taking the pipe.
                // SAFETY: The application is initialized and this is the only call that takes the pipe.
                let pipe = unsafe { hub_take_ui_pipe(process) };
                if pipe.is_null() {
                    return 1;
                }
                // SAFETY: The application transferred its end of the pipe to us.
                let descriptor = OwnedDescriptor::from_overlapped_handle(unsafe { OwnedHandle::from_raw_handle(pipe) });
                Transport::new(descriptor).map_err(|error| error.to_string())
            };
            let transport = match transport {
                Ok(transport) => transport,
                Err(error) => {
                    ak::warnln!("Could not connect to the UI: {error}");
                    return 1;
                }
            };
            // SAFETY: The newly created application lends its browser on the main thread.
            Some(unsafe { Service::connect(startup.browser, transport) })
        };
        // SAFETY: The application borrows the UI connection, if any, only for the duration of its event loop.
        unsafe { hub_execute_application(process, service.as_deref()) }
    })
}
