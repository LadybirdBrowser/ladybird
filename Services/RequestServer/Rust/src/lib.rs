/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The RequestServer service: the process that makes the network requests of the browser.

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../../Libraries/RustPanic.rs"]
mod rust_panic;

pub mod ipc_types;

#[cfg(all(unix, not(target_vendor = "apple")))]
mod curl;
#[cfg(all(unix, not(target_vendor = "apple")))]
mod curl_sys;
#[cfg(all(unix, not(target_vendor = "apple")))]
mod server;

#[cfg(all(unix, not(target_vendor = "apple")))]
mod entry {
    use core::ffi::c_void;
    use std::ffi::CString;
    use std::os::fd::{FromRawFd, RawFd};
    use std::os::unix::net::UnixStream;

    use libipc_rust::transport::Transport;

    use crate::curl_sys::{CURL_GLOBAL_DEFAULT, CURLE_OK, curl_global_init};
    use crate::server::{self, Options};

    /// Takes over the connection to the UI process, which it hands over as an inherited socket that
    /// `SOCKET_TAKEOVER=ipc:<fd>` names.
    fn take_over_transport() -> Result<Transport, String> {
        let takeover = std::env::var("SOCKET_TAKEOVER").map_err(|_| "SOCKET_TAKEOVER is not set".to_owned())?;
        let fd: RawFd = takeover
            .split(';')
            .find_map(|entry| entry.strip_prefix("ipc:"))
            .and_then(|fd| fd.parse().ok())
            .ok_or_else(|| format!("SOCKET_TAKEOVER names no socket: '{takeover}'"))?;
        // NB: Our children must not think that they were handed this socket too.
        // SAFETY: No other thread is running yet, so nothing reads the environment meanwhile.
        unsafe { std::env::remove_var("SOCKET_TAKEOVER") };
        // SAFETY: The UI process gave this process its end of a connected socket, which nothing else here owns.
        let socket = unsafe { UnixStream::from_raw_fd(fd) };
        Transport::new(socket.into()).map_err(|error| format!("could not start the transport: {error}"))
    }

    /// Bytes that the C++ entry point lends for the length of a call.
    #[repr(C)]
    pub struct FfiBytes {
        data: *const u8,
        length: usize,
    }

    impl FfiBytes {
        /// # Safety
        /// The bytes must be readable, or the length zero.
        unsafe fn to_string(&self) -> String {
            // SAFETY: The caller promises that the bytes are readable.
            String::from_utf8_lossy(unsafe { ak::slice_from_raw_parts(self.data, self.length) }).into_owned()
        }
    }

    type ApplySandbox = unsafe extern "C" fn(
        context: *mut c_void,
        substituted_files: *const FfiBytes,
        substituted_file_count: usize,
        disk_cache_directory: *const FfiBytes,
    ) -> bool;

    /// What the service is started with. The C++ entry point declares the same structure.
    #[repr(C)]
    pub struct FfiOptions {
        certificate_path: FfiBytes,
        mach_server_name: FfiBytes,
        http_disk_cache_mode: FfiBytes,
        resource_map_path: FfiBytes,
        cache_path: FfiBytes,
        stats_log_directory: FfiBytes,
        is_test_mode: bool,
        apply_sandbox: Option<ApplySandbox>,
        sandbox_context: *mut c_void,
    }

    /// Confines the process to the files that the service needs.
    fn apply_sandbox(
        options: &FfiOptions,
        substituted_files: &[String],
        disk_cache_directory: Option<&str>,
    ) -> Result<(), String> {
        let Some(apply_sandbox) = options.apply_sandbox else {
            return Ok(());
        };
        let lend = |string: &str| FfiBytes {
            data: string.as_ptr(),
            length: string.len(),
        };
        let substituted_files: Vec<FfiBytes> = substituted_files.iter().map(|file| lend(file)).collect();
        let disk_cache_directory = disk_cache_directory.map(lend);
        // SAFETY: The entry point gave a function to call with its context, and reads what it is lent during the call.
        let is_confined = unsafe {
            apply_sandbox(
                options.sandbox_context,
                substituted_files.as_ptr(),
                substituted_files.len(),
                disk_cache_directory
                    .as_ref()
                    .map_or(std::ptr::null(), std::ptr::from_ref),
            )
        };
        if is_confined {
            Ok(())
        } else {
            Err("could not apply the sandbox".to_owned())
        }
    }

    /// # Safety
    /// Everything that `ffi_options` lends must be readable.
    unsafe fn run(ffi_options: &FfiOptions) -> Result<(), String> {
        // SAFETY: The caller promises that the bytes are readable.
        let certificate_path = unsafe { ffi_options.certificate_path.to_string() };
        let options = Options {
            certificate_path: (!certificate_path.is_empty())
                .then(|| CString::new(certificate_path).ok())
                .flatten(),
            is_test_mode: ffi_options.is_test_mode,
        };

        // SAFETY: No other thread is running yet, which is when libcurl may be initialized.
        if unsafe { curl_global_init(CURL_GLOBAL_DEFAULT) } != CURLE_OK {
            return Err("could not initialize libcurl".to_owned());
        }

        // NB: The sandbox goes in before the runtime starts its threads, since Landlock only confines threads that
        //     start after it is applied.
        apply_sandbox(ffi_options, &[], None)?;

        let transport = take_over_transport()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| format!("could not start the runtime: {error}"))?;
        tokio::task::LocalSet::new().block_on(&runtime, server::run(transport, options));
        Ok(())
    }

    /// Runs the service until the UI process and every client have gone away, returning the process exit code.
    ///
    /// # Safety
    /// `options` must point to options whose bytes are readable.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn request_server_run(options: *const FfiOptions) -> i32 {
        // SAFETY: The caller promises that the options and what they lend are readable.
        match unsafe { run(&*options) } {
            Ok(()) => 0,
            Err(error) => {
                ak::warnln!("RequestServer: {error}");
                1
            }
        }
    }
}
